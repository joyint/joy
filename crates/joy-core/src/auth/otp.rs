// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! One-time password generation and verification for member onboarding.
//!
//! The admin runs `joy project member add <email>`, which emits an OTP
//! that is shared out-of-band with the new member. The new member runs
//! `joy auth --otp <code>` to redeem it, which unlocks setting their own
//! passphrase.
//!
//! What is stored of an invitation (the member's `enrollment_verifier`,
//! which the inviting manager signs): `"<salt_hex>:<hash_hex>:<key_hex>"`.
//! Salt and hash are 32 hex-encoded bytes each; the key is the public
//! identity key of the invitation (JOY-02F0-B6).
//!
//! One Argon2id run over the password gives a master value, and two
//! things come from it under different labels: the hash a redeemer is
//! checked against, and the seed of a key pair that only someone who
//! knows the password can rebuild. The public half is stored, so every
//! member who seals a team chat can put a key slot in for the invited
//! member; the invited member opens that slot with the password and
//! reads the team chats right after redeeming, without waiting for
//! anybody else to write.
//!
//! An invitation from before this has two parts, `"<salt_hex>:<hash_hex>"`
//! with the hash being the Argon2id output itself. It still redeems; it
//! names no key, so its member reads a team chat when the next member
//! saves it, as before.
//!
//! Argon2id with the derive-module's parameters.

use argon2::{Algorithm, Argon2, Params, Version};
use rand::distributions::{Alphanumeric, DistString};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::auth::{IdentityKeypair, PublicKey};
use crate::error::JoyError;

/// The label under which the stored hash comes from the master value.
const VERIFIER_LABEL: &[u8] = b"joy-invitation-verifier\0";
/// The label under which the seed of the invitation's key pair does.
const KEY_LABEL: &[u8] = b"joy-invitation-key\0";

/// Generate a fresh OTP formatted as `XXXX-XXXX-XXXX` using uppercase
/// alphanumeric characters (no ambiguous ones removed, kept simple).
pub fn generate_otp() -> String {
    let raw = Alphanumeric
        .sample_string(&mut rand::thread_rng(), 12)
        .to_uppercase();
    format!("{}-{}-{}", &raw[0..4], &raw[4..8], &raw[8..12])
}

/// What is stored of an invitation for this one-time password: salt,
/// hash and the invitation's public key (see the module doc).
pub fn hash_otp(otp: &str) -> Result<String, JoyError> {
    let mut salt = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut salt);
    let master = argon2id_raw(otp.as_bytes(), &salt)?;
    let key = IdentityKeypair::from_seed(&labelled(KEY_LABEL, &master)).public_key();
    Ok(format!(
        "{}:{}:{}",
        hex::encode(salt),
        hex::encode(labelled(VERIFIER_LABEL, &master)),
        key.to_hex()
    ))
}

/// Verify a plaintext OTP against what is stored of its invitation.
pub fn verify_otp(otp: &str, stored: &str) -> Result<bool, JoyError> {
    let parts = Stored::parse(stored)?;
    let master = argon2id_raw(otp.as_bytes(), &parts.salt)?;
    let actual = match parts.key {
        Some(_) => labelled(VERIFIER_LABEL, &master),
        // an invitation from before the key: the hash is the run itself
        None => master,
    };
    // constant-time comparison
    Ok(constant_time_eq(&actual, &parts.hash))
}

/// The public key of an invitation: what a team chat is sealed for
/// while the invited member has no key of their own. `None` for an
/// invitation from before the key, or for a text that is none.
pub fn invitation_key(stored: &str) -> Option<PublicKey> {
    Stored::parse(stored).ok()?.key
}

/// The seed of the invitation's key pair, rebuilt from the one-time
/// password: what opens the key slots the team chats hold for the
/// invitation. `None` when the password is not this invitation's, or
/// the invitation names no key.
pub fn invitation_seed(otp: &str, stored: &str) -> Option<[u8; 32]> {
    let parts = Stored::parse(stored).ok()?;
    parts.key.as_ref()?;
    let master = argon2id_raw(otp.as_bytes(), &parts.salt).ok()?;
    constant_time_eq(&labelled(VERIFIER_LABEL, &master), &parts.hash)
        .then(|| labelled(KEY_LABEL, &master))
}

/// The parts of a stored invitation.
struct Stored {
    salt: Vec<u8>,
    hash: Vec<u8>,
    key: Option<PublicKey>,
}

impl Stored {
    fn parse(stored: &str) -> Result<Self, JoyError> {
        let mut parts = stored.split(':');
        let (Some(salt_hex), Some(hash_hex), key_hex, None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(JoyError::AuthFailed(
                "otp_hash has wrong format (expected salt:hash)".into(),
            ));
        };
        let salt = hex::decode(salt_hex)
            .map_err(|e| JoyError::AuthFailed(format!("invalid otp salt: {e}")))?;
        let hash = hex::decode(hash_hex)
            .map_err(|e| JoyError::AuthFailed(format!("invalid otp hash: {e}")))?;
        let key = key_hex
            .map(|hex| {
                PublicKey::from_hex(hex)
                    .map_err(|e| JoyError::AuthFailed(format!("invalid invitation key: {e}")))
            })
            .transpose()?;
        Ok(Self { salt, hash, key })
    }
}

/// One value out of the master value, under a label of its own.
fn labelled(label: &[u8], master: &[u8; 32]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(label);
    hasher.update(master);
    hasher.finalize().into()
}

fn argon2id_raw(material: &[u8], salt: &[u8]) -> Result<[u8; 32], JoyError> {
    // The parameters of joy_crypt::kdf::derive_argon2id. Kept inline here
    // to avoid dragging the OTP path into joy-crypt's surface area.
    let params: Params = Params::new(65536, 3, 4, Some(32))
        .map_err(|e| JoyError::AuthFailed(format!("argon2 params: {e}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = [0u8; 32];
    argon2
        .hash_password_into(material, salt, &mut out)
        .map_err(|e| JoyError::AuthFailed(format!("otp hashing failed: {e}")))?;
    Ok(out)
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

    #[test]
    fn otp_format() {
        let otp = generate_otp();
        assert_eq!(otp.len(), 14);
        assert_eq!(otp.chars().filter(|c| *c == '-').count(), 2);
        assert!(otp.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    }

    #[test]
    fn hash_and_verify_roundtrip() {
        let otp = generate_otp();
        let stored = hash_otp(&otp).unwrap();
        assert!(verify_otp(&otp, &stored).unwrap());
        assert!(!verify_otp("WRONG-CODE-1234", &stored).unwrap());
    }

    /// An invitation written before it named a key (salt and the
    /// Argon2id run itself) still redeems, and names no key.
    #[test]
    fn an_invitation_from_before_the_key_still_verifies() {
        let otp = "ABCD-EFGH-IJKL";
        let salt = [7u8; 32];
        let old = format!(
            "{}:{}",
            hex::encode(salt),
            hex::encode(argon2id_raw(otp.as_bytes(), &salt).unwrap())
        );
        assert!(verify_otp(otp, &old).unwrap());
        assert!(!verify_otp("WRONG-CODE-1234", &old).unwrap());
        assert!(invitation_key(&old).is_none());
        assert!(invitation_seed(otp, &old).is_none());
    }

    /// The key an invitation names is the public half of the pair the
    /// password rebuilds, and of no other password.
    #[test]
    fn the_password_rebuilds_the_key_the_invitation_names() {
        let otp = generate_otp();
        let stored = hash_otp(&otp).unwrap();
        let named = invitation_key(&stored).expect("an invitation names its key");
        let seed = invitation_seed(&otp, &stored).expect("the password rebuilds the seed");
        assert_eq!(
            IdentityKeypair::from_seed(&seed).public_key().to_hex(),
            named.to_hex()
        );
        assert!(invitation_seed("WRONG-CODE-1234", &stored).is_none());
    }

    /// What is stored does not hand out the seed: the hash and the seed
    /// come from the master value under different labels.
    #[test]
    fn the_stored_hash_is_not_the_seed() {
        let otp = generate_otp();
        let stored = hash_otp(&otp).unwrap();
        let hash_hex = stored.split(':').nth(1).unwrap();
        let seed = invitation_seed(&otp, &stored).unwrap();
        assert_ne!(hex::encode(seed), hash_hex);
    }

    #[test]
    fn malformed_stored_hash_errors() {
        let otp = "ABCD-EFGH-IJKL";
        let err = verify_otp(otp, "no-colon-here").unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(_)));
    }
}
