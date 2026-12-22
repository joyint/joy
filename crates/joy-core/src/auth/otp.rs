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
//! which the inviting manager signs) and the key it names is
//! `joy_chat::invitation`'s rule (JOY-02F0-B6): the browser seals for that
//! key and rebuilds its seed with the same code. This module is the
//! joy-core face of it, in joy-core's error language.

use rand::distributions::{Alphanumeric, DistString};

use crate::auth::{generate_salt, PublicKey};
use crate::error::JoyError;

/// Generate a fresh OTP formatted as `XXXX-XXXX-XXXX` using uppercase
/// alphanumeric characters (no ambiguous ones removed, kept simple).
pub fn generate_otp() -> String {
    let raw = Alphanumeric
        .sample_string(&mut rand::thread_rng(), 12)
        .to_uppercase();
    format!("{}-{}-{}", &raw[0..4], &raw[4..8], &raw[8..12])
}

/// What is stored of an invitation for this one-time password: salt,
/// hash and the invitation's public key.
pub fn hash_otp(otp: &str) -> Result<String, JoyError> {
    joy_chat::invitation::stored(otp, &generate_salt()).map_err(auth_failed)
}

/// Verify a plaintext OTP against what is stored of its invitation.
pub fn verify_otp(otp: &str, stored: &str) -> Result<bool, JoyError> {
    joy_chat::invitation::verify(otp, stored).map_err(auth_failed)
}

/// The public key of an invitation: what a team chat is sealed for
/// while the invited member has no key of their own. `None` for an
/// invitation from before the key, or for a text that is none.
pub fn invitation_key(stored: &str) -> Option<PublicKey> {
    joy_chat::invitation::key(stored)
}

/// The seed of the invitation's key pair, rebuilt from the one-time
/// password: what opens the key slots the team chats hold for the
/// invitation. `None` when the password is not this invitation's, or
/// the invitation names no key.
pub fn invitation_seed(otp: &str, stored: &str) -> Option<[u8; 32]> {
    joy_chat::invitation::seed(otp, stored)
}

fn auth_failed(e: joy_chat::ChatError) -> JoyError {
    JoyError::AuthFailed(e.to_string())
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
        assert!(invitation_seed(&otp, &stored).is_some());
        assert!(invitation_key(&stored).is_some());
    }

    #[test]
    fn malformed_stored_hash_errors() {
        let otp = "ABCD-EFGH-IJKL";
        let err = verify_otp(otp, "no-colon-here").unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(_)));
    }
}
