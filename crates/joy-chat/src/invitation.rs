// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! What is stored of an invitation, and the key it names (JOY-02F0-B6).
//!
//! A manager invites a person with a one-time password. The member's
//! `enrollment_verifier`, which the manager signs, keeps
//! `"<salt_hex>:<hash_hex>:<key_hex>"`: salt and hash are 32 bytes each,
//! the key is the public identity key of the invitation.
//!
//! One Argon2id run over the password gives a master value, and two
//! things come from it under different labels: the hash a redeemer is
//! checked against, and the seed of a key pair that only someone who
//! knows the password can rebuild. Every member who seals a team chat
//! puts a key slot in for the invitation's public key; the invited member
//! opens that slot with the password and reads the team chats right
//! after redeeming, without waiting for anybody else to write.
//!
//! An invitation from before this has two parts, `"<salt_hex>:<hash_hex>"`
//! with the hash being the Argon2id output itself. It still redeems; it
//! names no key, so its member reads a team chat when the next member
//! saves it, as before.
//!
//! The password stays with the two people who share it. Whoever invites
//! makes it and stores only the verifier; whoever redeems proves it with
//! a signature by the invitation's key over the identity they set up
//! ([`prove`], [`proven`]). Whoever checks a redemption, a platform among
//! them, sees the verifier and the signature, never the password.
//!
//! This lives here and not in joy-core because the browser has to do the
//! same: it makes the password, seals for the key, rebuilds the seed and
//! proves in WebAssembly, and one implementation is the only way the
//! sides cannot drift apart.

use joy_crypt::identity::{Keypair, PublicKey};
use joy_crypt::kdf::{derive_argon2id, Salt};
use rand::distributions::{Alphanumeric, DistString};
use sha2::{Digest, Sha256};

use crate::error::ChatError;

/// The label under which the stored hash comes from the master value.
const VERIFIER_LABEL: &[u8] = b"joy-invitation-verifier\0";
/// The label under which the seed of the invitation's key pair does.
const KEY_LABEL: &[u8] = b"joy-invitation-key\0";

/// The label of what a redeemer signs.
const REDEEM_LABEL: &[u8] = b"joy-invitation-redeem\0";

/// A fresh one-time password, `XXXX-XXXX-XXXX` out of upper-case letters
/// and digits: 62 bits, and every guess costs one Argon2id run.
pub fn new_password() -> String {
    let raw = Alphanumeric
        .sample_string(&mut rand::thread_rng(), 12)
        .to_uppercase();
    format!("{}-{}-{}", &raw[0..4], &raw[4..8], &raw[8..12])
}

/// The identity a redeemer sets up, as it goes into their member entry:
/// what the proof of a redemption is bound to.
#[derive(Debug, Clone, Copy)]
pub struct Material<'a> {
    pub verify_key: &'a str,
    pub kdf_nonce: &'a str,
    pub seed_wrap: &'a str,
    pub seed_wrap_recovery: &'a str,
}

/// What a redeemer signs: this invitation and the identity they set up
/// with it, so a proof enrolls exactly that identity and nothing else.
fn redemption(stored: &str, material: &Material<'_>) -> Vec<u8> {
    let mut out = REDEEM_LABEL.to_vec();
    for part in [
        stored,
        material.verify_key,
        material.kdf_nonce,
        material.seed_wrap,
        material.seed_wrap_recovery,
    ] {
        out.extend_from_slice(&(part.len() as u32).to_be_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// Prove the password of this invitation for the identity a redeemer sets
/// up, without handing the password over: the signature (hex) by the
/// invitation's key. `None` when the password is not this invitation's,
/// or the invitation names no key.
pub fn prove(otp: &str, stored: &str, material: &Material<'_>) -> Option<String> {
    let seed = seed(otp, stored)?;
    Some(hex::encode(
        Keypair::from_seed(&seed).sign(&redemption(stored, material)),
    ))
}

/// Whether `proof` proves this invitation's password for this identity.
pub fn proven(stored: &str, material: &Material<'_>, proof: &str) -> bool {
    let (Some(key), Ok(signature)) = (key(stored), hex::decode(proof.trim())) else {
        return false;
    };
    key.verify(&redemption(stored, material), &signature)
        .is_ok()
}

/// What is stored of an invitation for this one-time password and salt:
/// salt, hash and the invitation's public key.
pub fn stored(otp: &str, salt: &Salt) -> Result<String, ChatError> {
    let master = master(otp, salt)?;
    let key = Keypair::from_seed(&labelled(KEY_LABEL, &master)).public_key();
    Ok(format!(
        "{}:{}:{}",
        salt.to_hex(),
        hex::encode(labelled(VERIFIER_LABEL, &master)),
        key.to_hex()
    ))
}

/// Whether the one-time password is the one this invitation was stored
/// for. An invitation from before the key compares the run itself.
pub fn verify(otp: &str, stored: &str) -> Result<bool, ChatError> {
    let parts = Stored::parse(stored)?;
    let master = master(otp, &parts.salt)?;
    let actual = match parts.key {
        Some(_) => labelled(VERIFIER_LABEL, &master),
        None => master,
    };
    Ok(constant_time_eq(&actual, &parts.hash))
}

/// The public key of an invitation: what a team chat is sealed for while
/// the invited member has no key of their own. `None` for an invitation
/// from before the key, or for a text that is none.
pub fn key(stored: &str) -> Option<PublicKey> {
    Stored::parse(stored).ok()?.key
}

/// The seed of the invitation's key pair, rebuilt from the one-time
/// password: what opens the key slots the team chats hold for the
/// invitation. `None` when the password is not this invitation's, or the
/// invitation names no key.
pub fn seed(otp: &str, stored: &str) -> Option<[u8; 32]> {
    let parts = Stored::parse(stored).ok()?;
    parts.key.as_ref()?;
    let master = master(otp, &parts.salt).ok()?;
    constant_time_eq(&labelled(VERIFIER_LABEL, &master), &parts.hash)
        .then(|| labelled(KEY_LABEL, &master))
}

/// The key a member is sealed for: their own, or while they have none,
/// the one their invitation names. The one rule for the store and the
/// browser, so a chat reaches the same people whoever saves it.
pub fn sealing_key(verify_key: Option<&str>, invitation: Option<&str>) -> Option<PublicKey> {
    match verify_key.filter(|k| !k.is_empty()) {
        Some(hex) => PublicKey::from_hex(hex).ok(),
        None => key(invitation?),
    }
}

/// The parts of a stored invitation.
struct Stored {
    salt: Salt,
    hash: Vec<u8>,
    key: Option<PublicKey>,
}

impl Stored {
    fn parse(stored: &str) -> Result<Self, ChatError> {
        let mut parts = stored.split(':');
        let (Some(salt_hex), Some(hash_hex), key_hex, None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(ChatError::Format(
                "otp_hash has wrong format (expected salt:hash)".into(),
            ));
        };
        let salt = Salt::from_hex(salt_hex)
            .map_err(|e| ChatError::Format(format!("invalid otp salt: {e}")))?;
        let hash = hex::decode(hash_hex)
            .map_err(|e| ChatError::Format(format!("invalid otp hash: {e}")))?;
        let key = key_hex
            .map(|hex| {
                PublicKey::from_hex(hex)
                    .map_err(|e| ChatError::Format(format!("invalid invitation key: {e}")))
            })
            .transpose()?;
        Ok(Self { salt, hash, key })
    }
}

/// The one Argon2id run over the password.
fn master(otp: &str, salt: &Salt) -> Result<[u8; 32], ChatError> {
    derive_argon2id(otp, salt)
        .map(|key| *key.as_bytes())
        .map_err(|e| ChatError::auth(format!("otp hashing failed: {e}")))
}

/// One value out of the master value, under a label of its own.
fn labelled(label: &[u8], master: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(label);
    hasher.update(master);
    hasher.finalize().into()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut d = 0u8;
    for i in 0..a.len() {
        d |= a[i] ^ b[i];
    }
    d == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTP: &str = "ABCD-EFGH-IJKL";

    fn salt() -> Salt {
        Salt::from_bytes([7u8; 32])
    }

    /// An invitation written before it named a key (salt and the
    /// Argon2id run itself) still verifies, and names no key.
    #[test]
    fn an_invitation_from_before_the_key_still_verifies() {
        let old = format!(
            "{}:{}",
            salt().to_hex(),
            hex::encode(master(OTP, &salt()).unwrap())
        );
        assert!(verify(OTP, &old).unwrap());
        assert!(!verify("WRONG-CODE-1234", &old).unwrap());
        assert!(key(&old).is_none());
        assert!(seed(OTP, &old).is_none());
    }

    /// The key an invitation names is the public half of the pair the
    /// password rebuilds, and of no other password.
    #[test]
    fn the_password_rebuilds_the_key_the_invitation_names() {
        let stored = stored(OTP, &salt()).unwrap();
        assert!(verify(OTP, &stored).unwrap());
        assert!(!verify("WRONG-CODE-1234", &stored).unwrap());
        let named = key(&stored).expect("an invitation names its key");
        let seed = seed(OTP, &stored).expect("the password rebuilds the seed");
        assert_eq!(
            Keypair::from_seed(&seed).public_key().to_hex(),
            named.to_hex()
        );
        assert!(super::seed("WRONG-CODE-1234", &stored).is_none());
    }

    /// What is stored does not hand out the seed: the hash and the seed
    /// come from the master value under different labels.
    #[test]
    fn the_stored_hash_is_not_the_seed() {
        let stored = stored(OTP, &salt()).unwrap();
        let hash_hex = stored.split(':').nth(1).unwrap();
        assert_ne!(hex::encode(seed(OTP, &stored).unwrap()), hash_hex);
    }

    /// A member is sealed for their own key once they hold one, for the
    /// invitation's key before, and for nothing without either.
    #[test]
    fn a_member_is_sealed_for_their_own_key_first() {
        let stored = stored(OTP, &salt()).unwrap();
        let own = Keypair::from_seed(&[3u8; 32]).public_key().to_hex();
        assert_eq!(
            sealing_key(Some(&own), Some(&stored)).unwrap().to_hex(),
            own
        );
        assert_eq!(
            sealing_key(Some(""), Some(&stored)).unwrap().to_hex(),
            key(&stored).unwrap().to_hex()
        );
        assert!(sealing_key(None, None).is_none());
        let old = format!("{}:{}", salt().to_hex(), "00".repeat(32));
        assert!(sealing_key(None, Some(&old)).is_none());
    }

    fn material(verify_key: &str) -> Material<'_> {
        Material {
            verify_key,
            kdf_nonce: "aa",
            seed_wrap: "bb",
            seed_wrap_recovery: "cc",
        }
    }

    /// The password is proven without being handed over, for exactly the
    /// identity it was proven for, and for this invitation only.
    #[test]
    fn a_redemption_is_proven_without_the_password() {
        let stored = stored(OTP, &salt()).unwrap();
        let proof = prove(OTP, &stored, &material("11")).expect("the password proves");
        assert!(!proof.contains(OTP));
        assert!(proven(&stored, &material("11"), &proof));
        // another identity under the same proof: refused
        assert!(!proven(&stored, &material("22"), &proof));
        // another invitation of the same person: refused
        let renewed = super::stored(OTP, &Salt::from_bytes([8u8; 32])).unwrap();
        assert!(!proven(&renewed, &material("11"), &proof));
        // a wrong password proves nothing
        assert!(prove("WRONG-CODE-1234", &stored, &material("11")).is_none());
        assert!(!proven(&stored, &material("11"), "zz"));
    }

    /// An invitation from before the key cannot be proven this way.
    #[test]
    fn an_invitation_without_a_key_proves_nothing() {
        let old = format!(
            "{}:{}",
            salt().to_hex(),
            hex::encode(master(OTP, &salt()).unwrap())
        );
        assert!(prove(OTP, &old, &material("11")).is_none());
        assert!(!proven(&old, &material("11"), "00"));
    }

    #[test]
    fn a_new_password_has_its_shape() {
        let otp = new_password();
        assert_eq!(otp.len(), 14);
        assert!(otp.split('-').all(|part| part.len() == 4
            && part
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())));
    }

    #[test]
    fn a_text_that_is_no_invitation_is_refused() {
        assert!(verify(OTP, "nocolon").is_err());
        assert!(verify(OTP, "zz:zz").is_err());
        assert!(verify(OTP, "a:b:c:d").is_err());
        assert!(key("nocolon").is_none());
    }
}
