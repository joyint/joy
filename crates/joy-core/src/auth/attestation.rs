// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Per-member attestation signing and verification. Each non-founder member in
//! `project.yaml` carries an attestation signed by a manage-capable member;
//! verification is local, the attester's public key read from the same file.
//!
//! Signed subset (`AttestationSignedFields`): `email`, `capabilities`,
//! `enrollment_verifier`. `verify_key` is excluded so a passphrase change does
//! not break the attestation. After OTP redemption clears
//! `enrollment_verifier`, verification ignores the signed one (kept for audit).

use chrono::Utc;

use super::{IdentityKeypair, PublicKey};
use crate::error::JoyError;
use crate::model::project::{Attestation, AttestationSignedFields, Member, MemberCapabilities};

/// Produce an attestation over `signed_fields` using the given attester
/// identity keypair.
pub fn sign_attestation(
    attester_email: &str,
    attester_keypair: &IdentityKeypair,
    signed_fields: AttestationSignedFields,
) -> Attestation {
    let bytes = signed_fields.canonical_bytes();
    let signature = attester_keypair.sign(&bytes);
    Attestation {
        attester: attester_email.into(),
        signed_fields,
        signed_at: Utc::now(),
        signature: hex::encode(signature),
    }
}

/// Build the signed-fields snapshot for a target member.
pub fn signed_fields_for(
    email: &str,
    capabilities: &MemberCapabilities,
    enrollment_verifier: Option<&str>,
) -> AttestationSignedFields {
    AttestationSignedFields {
        email: email.to_string(),
        capabilities: capabilities.clone(),
        enrollment_verifier: enrollment_verifier.map(|s| s.to_string()),
    }
}

/// Verify a member's attestation against its attester's public key and the
/// member's current state:
/// 1. the signature verifies over `attestation.signed_fields`;
/// 2. `signed_fields.email` matches `member_email`;
/// 3. `signed_fields.capabilities` matches the member's capabilities;
/// 4. `signed_fields.enrollment_verifier` matches the member's, unless the
///    member's is `None` (post-redemption).
pub fn verify_attestation(
    attestation: &Attestation,
    attester_public_key: &PublicKey,
    member_email: &str,
    member: &Member,
) -> Result<(), JoyError> {
    let sig_bytes = hex::decode(&attestation.signature)
        .map_err(|e| JoyError::AuthFailed(format!("attestation signature is not hex: {e}")))?;

    // Recompute the signed bytes with the authoritative e-mail from the caller
    // (`email_for`: project.yaml key in open mode, decrypted members.yaml in
    // anonymous mode), not the stored value. Anonymously the stored
    // `signed_fields.email` is an opaque-id placeholder; the signature stays
    // frozen over the original e-mail and verifies since `email_for` yields the
    // identical address. That proves the attester signed for exactly this
    // member.
    let mut signed = attestation.signed_fields.clone();
    signed.email = member_email.to_string();
    let canonical = signed.canonical_bytes();
    attester_public_key
        .verify(&canonical, &sig_bytes)
        .map_err(|_| JoyError::AuthFailed("attestation signature does not verify".into()))?;

    if attestation.signed_fields.capabilities != member.capabilities {
        return Err(JoyError::AuthFailed(
            "attestation capabilities do not match member".into(),
        ));
    }
    // enrollment_verifier match is required only while the member still has one.
    // Post-redemption the stored value is cleared; the attestation's
    // historical value is accepted.
    if let Some(current) = &member.enrollment_verifier {
        if attestation.signed_fields.enrollment_verifier.as_deref() != Some(current.as_str()) {
            return Err(JoyError::AuthFailed(
                "attestation enrollment_verifier does not match member".into(),
            ));
        }
    }
    Ok(())
}

/// Whether every member, including a former trust root, must carry an
/// attestation. The founder may stay unattested while solo; once any pair
/// mutually attests, the chain is closed and a lone unattested entry is
/// tampering. Shared by CLI and desktop.
pub fn founder_must_be_attested(project: &crate::model::project::Project) -> bool {
    let unattested = project
        .member_values()
        .filter(|m| m.attestation.is_none())
        .count();
    if unattested > 1 {
        return true;
    }
    if unattested == 1 && has_mutual_attestation_pair(project) {
        return true;
    }
    false
}

fn has_mutual_attestation_pair(project: &crate::model::project::Project) -> bool {
    for (email, member) in project.members() {
        let Some(att) = &member.attestation else {
            continue;
        };
        if let Some(attester) = project.member_by_key(att.attester.id()) {
            if let Some(attester_att) = &attester.attestation {
                if attester_att.attester.id() == email {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::project::{CapabilityConfig, MemberCapabilities};

    fn make_kp() -> IdentityKeypair {
        IdentityKeypair::from_random()
    }

    fn fresh_member(caps: MemberCapabilities, otp: Option<String>) -> Member {
        let mut m = Member::person(caps);
        m.enrollment_verifier = otp;
        m
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for(
            "alice@example.com",
            &MemberCapabilities::All,
            Some("deadbeef"),
        );
        let att = sign_attestation("horst@example.com", &kp, fields);
        let member = fresh_member(MemberCapabilities::All, Some("deadbeef".into()));
        verify_attestation(&att, &pk, "alice@example.com", &member).unwrap();
    }

    #[test]
    fn verify_fails_on_tampered_capability() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, None);
        let att = sign_attestation("horst@example.com", &kp, fields);

        let mut caps = std::collections::BTreeMap::new();
        caps.insert(
            crate::model::item::Capability::Implement,
            CapabilityConfig::default(),
        );
        let member = fresh_member(MemberCapabilities::Specific(caps), None);

        let err = verify_attestation(&att, &pk, "alice@example.com", &member).unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(msg) if msg.contains("capabilities")));
    }

    #[test]
    fn verify_fails_on_tampered_signature() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, None);
        let mut att = sign_attestation("horst@example.com", &kp, fields);
        let mut bytes: Vec<char> = att.signature.chars().collect();
        bytes[0] = if bytes[0] == '0' { '1' } else { '0' };
        att.signature = bytes.into_iter().collect();

        let member = fresh_member(MemberCapabilities::All, None);
        let err = verify_attestation(&att, &pk, "alice@example.com", &member).unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(msg) if msg.contains("signature")));
    }

    #[test]
    fn verify_accepts_cleared_enrollment_verifier_post_redemption() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, Some("abcd"));
        let att = sign_attestation("horst@example.com", &kp, fields);
        // enrollment_verifier cleared after redemption: still verifies.
        let member = fresh_member(MemberCapabilities::All, None);
        verify_attestation(&att, &pk, "alice@example.com", &member).unwrap();
    }

    #[test]
    fn verify_survives_anonymous_id_placeholder() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, None);
        let mut att = sign_attestation("horst@example.com", &kp, fields);

        // Switching to anonymous replaces the plaintext e-mail in the stored
        // attestation (and the attester) with opaque ids; the signature is
        // deliberately NOT recomputed (frozen bytes).
        att.signed_fields.email = "m-alice".to_string();
        att.attester = "m-horst".into();

        // Verification injects the authoritative e-mail from email_for and
        // still passes: the signed bytes are reconstructed over the real
        // address, which is bit-identical to what was signed.
        let member = fresh_member(MemberCapabilities::All, None);
        verify_attestation(&att, &pk, "alice@example.com", &member).unwrap();

        assert!(verify_attestation(&att, &pk, "mallory@example.com", &member).is_err());
    }

    #[test]
    fn verify_fails_on_email_mismatch() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, None);
        let att = sign_attestation("horst@example.com", &kp, fields);
        let member = fresh_member(MemberCapabilities::All, None);
        // The e-mail enters verification cryptographically: bytes are
        // recomputed from the authoritative `member_email`, so another address
        // fails the signature check itself.
        let err = verify_attestation(&att, &pk, "bob@example.com", &member).unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(msg) if msg.contains("signature")));
    }

    #[test]
    fn verify_fails_on_enrollment_verifier_mismatch_before_redemption() {
        let kp = make_kp();
        let pk = kp.public_key();
        let fields = signed_fields_for("alice@example.com", &MemberCapabilities::All, Some("AAAA"));
        let att = sign_attestation("horst@example.com", &kp, fields);
        let member = fresh_member(MemberCapabilities::All, Some("BBBB".into()));
        let err = verify_attestation(&att, &pk, "alice@example.com", &member).unwrap_err();
        assert!(matches!(err, JoyError::AuthFailed(msg) if msg.contains("enrollment_verifier")));
    }
}
