// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! One-time password generation and verification for member onboarding.
//!
//! `joy project member add <email>` emits an OTP that is shared out-of-band;
//! the new member redeems it with `joy auth --otp <code>` and sets their own
//! passphrase.
//!
//! The stored invitation (`enrollment_verifier`, signed by the inviting
//! manager) and its key follow `joy_chat::invitation`; this module wraps it in
//! joy-core's errors.

use crate::auth::{generate_salt, PublicKey};
use crate::error::JoyError;

/// Generate a fresh OTP formatted as `XXXX-XXXX-XXXX` using uppercase
/// alphanumeric characters, by the rule the browser makes it with too.
pub fn generate_otp() -> String {
    joy_chat::invitation::new_password()
}

/// What is stored of an invitation for this one-time password: salt,
/// hash and the invitation's public key.
pub fn hash_otp(otp: &str) -> Result<String, JoyError> {
    joy_chat::invitation::stored(otp, &generate_salt()).map_err(auth_failed)
}

pub fn verify_otp(otp: &str, stored: &str) -> Result<bool, JoyError> {
    joy_chat::invitation::verify(otp, stored).map_err(auth_failed)
}

/// The public key of an invitation: what a team chat is sealed for while the
/// invited member has no key of their own. `None` for an invitation without a
/// key, or for text that is no invitation.
pub fn invitation_key(stored: &str) -> Option<PublicKey> {
    joy_chat::invitation::key(stored)
}

/// The seed of the invitation's key pair, rebuilt from the one-time password.
/// `None` when the password is not this invitation's or the invitation names no
/// key.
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
