// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Redeem a delegation token into an AI session: the core shared by `joy auth
//! --token` and the platform's in-process redemption.
//!
//! Validates the token and builds the session and `JOY_SESSION` value; the
//! caller saves the session file and decides whether to log.

use crate::auth::session::{self, SessionToken};
use crate::auth::{token, IdentityKeypair, PublicKey};
use crate::error::JoyError;
use crate::model::project::{AiDelegationEntry, Project};

/// Everything a caller needs to persist the session and hand its handle to a
/// joy CLI.
pub struct RedeemedSession {
    /// The signed session token to persist with
    /// [`session::save_session`] (in whatever `XDG_STATE_HOME` the caller
    /// has arranged).
    pub token: SessionToken,
    /// The `joy_s_...` value for the consumer's `JOY_SESSION` env var. A
    /// credential: never log it.
    pub session_env: String,
    pub member: String,
    /// The delegating operator as the token names them: their at-rest member
    /// key, or a cleartext address in an older token. Pass it through
    /// [`crate::privacy::delegated_by_at_rest`] before writing it into a repo.
    pub delegated_by: String,
}

/// A delegation token that holds against the project as it stands.
pub(super) struct Checked<'a> {
    pub token: token::DelegationToken,
    pub claims: token::DelegationClaims,
    /// The delegator's entry the token was issued under.
    pub entry: &'a AiDelegationEntry,
    /// The member the token is for, by its key in the project.
    pub member: String,
}

/// Validate `token_str` against `project`: the delegator a member with a key,
/// their delegation standing, both signatures, project and expiry, and the
/// member it is for registered.
pub(super) fn check<'a>(
    project: &'a Project,
    project_id: &str,
    token_str: &str,
) -> Result<Checked<'a>, JoyError> {
    let delegation = token::decode_token(token_str)?;

    // `delegated_by` is the raw git e-mail or the at-rest member key (the app's
    // attested add). Accept both: an at-rest key fails the e-mail matcher in
    // anonymous mode.
    let human = &delegation.claims.delegated_by;
    let human_member = project
        .member_by_key(human)
        .or_else(|| project.member_by_email(human))
        .ok_or_else(|| {
            JoyError::AuthFailed(format!(
                "delegating member {} is not registered",
                crate::member_ref::resolve_str(human)
            ))
        })?;
    let human_pk_hex = human_member.verify_key.as_ref().ok_or_else(|| {
        JoyError::AuthFailed(format!(
            "delegating member {} has no public key registered",
            crate::member_ref::resolve_str(human)
        ))
    })?;
    let human_pk = PublicKey::from_hex(human_pk_hex)?;

    // The stable delegation entry for this AI member under that operator.
    let ai_member_id = &delegation.claims.ai_member;
    let delegation_entry = human_member.delegation_to(ai_member_id).ok_or_else(|| {
        JoyError::AuthFailed(format!(
            "no delegation registered for {ai_member_id} by {human}"
        ))
    })?;
    let delegation_pk = PublicKey::from_hex(&delegation_entry.delegation_verifier)?;

    // Dual signatures + project + expiry. Tokens are multi-use within TTL.
    let claims = token::validate_token(&delegation, &human_pk, &delegation_pk, project_id)?;

    // The member the token is for. Its signatures are checked over the claims
    // as they stand, so a token that names the legacy form of an AI member ends
    // here.
    let member = project.member_key(&claims.ai_member).ok_or_else(|| {
        JoyError::AuthFailed(format!(
            "AI member {} is not registered in this project",
            claims.ai_member
        ))
    })?;
    Ok(Checked {
        token: delegation,
        claims,
        entry: delegation_entry,
        member,
    })
}

/// Validate `token_str` against `project` and build an AI session: dual
/// signature, expiry, project, AI-member registration, ephemeral keypair. A
/// `crypt` token's delegation key travels in `JOY_SESSION`. Touches neither
/// disk nor the event log.
pub fn redeem_ai_session(
    project: &Project,
    project_id: &str,
    token_str: &str,
) -> Result<RedeemedSession, JoyError> {
    redeem(project, project_id, token_str, None)
}

/// As [`redeem_ai_session`], with a session that lasts as long as the token.
pub fn redeem_ai_session_for_token_life(
    project: &Project,
    project_id: &str,
    token_str: &str,
) -> Result<RedeemedSession, JoyError> {
    redeem(project, project_id, token_str, Some(UNBOUNDED))
}

/// The life of a session whose token does not expire.
const UNBOUNDED: chrono::Duration = chrono::Duration::days(36_500);

fn redeem(
    project: &Project,
    project_id: &str,
    token_str: &str,
    ttl: Option<chrono::Duration>,
) -> Result<RedeemedSession, JoyError> {
    let Checked {
        token: delegation,
        claims,
        entry: delegation_entry,
        member: ai_member,
    } = check(project, project_id, token_str)?;
    if !project.is_ai(&ai_member) {
        return Err(JoyError::AuthFailed(format!(
            "{ai_member} is not an AI member, so there is no session for it"
        )));
    }

    // Ephemeral per-session keypair: its private half rides only in JOY_SESSION
    // and proves possession; its public half is recorded in the claims.
    let ephemeral_keypair = IdentityKeypair::from_random();
    let ephemeral_private = ephemeral_keypair.to_seed_bytes();

    // The delegation key the token carries: it is the AI's identity for
    // everything it does with it, chats and zones alike. It must match the
    // registered verifier or the delegation was rotated since issuance.
    let delegation_private: Option<[u8; 32]> = {
        match delegation.delegation_private_key.as_ref() {
            Some(hex_seed) => {
                let bytes = hex::decode(hex_seed).map_err(|e| {
                    JoyError::AuthFailed(format!("token has malformed delegation_private_key: {e}"))
                })?;
                let seed: [u8; 32] = bytes.try_into().map_err(|_| {
                    JoyError::AuthFailed("token's delegation_private_key is not 32 bytes".into())
                })?;
                if IdentityKeypair::from_seed(&seed).public_key().to_hex()
                    != delegation_entry.delegation_verifier
                {
                    return Err(JoyError::AuthFailed(
                        "token's delegation_private_key does not match the registered \
                         delegation_verifier; the delegation may have been rotated"
                            .into(),
                    ));
                }
                Some(seed)
            }
            // A token without the key can still authenticate; whatever needs
            // the key says so where it is needed.
            None => None,
        }
    };

    // Record the delegating human in the signed claims. Bound the session to
    // the token expiry.
    let delegated_by_at_rest = crate::privacy::delegated_by_at_rest(project, &claims.delegated_by);
    let token_obj = session::create_session_for_ai(
        &ephemeral_keypair,
        &ai_member,
        project_id,
        ttl,
        &delegation_entry.delegation_verifier,
        claims.expires,
        session::Delegator {
            member: delegated_by_at_rest,
            grant: token::grant_scope(&claims).map(str::to_string),
            job: token::job_scope(&claims).map(str::to_string),
        },
    );

    let sid = session::session_storage_id(project_id, &token_obj.claims);
    let session_env =
        session::encode_session_env_full(&sid, &ephemeral_private, delegation_private.as_ref());

    Ok(RedeemedSession {
        token: token_obj,
        session_env,
        member: ai_member,
        delegated_by: claims.delegated_by.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token::{create_token, encode_token, TokenIssueParams, TokenSigningKeys};
    use crate::model::project::{Member, MemberCapabilities};

    const AI: &str = "claude";
    const HUMAN: &str = "human@example.com";
    const PID: &str = "TST";

    // A project where HUMAN has delegated to AI, wired so a crypt token from
    // that delegation redeems.
    fn project_with_delegation() -> (Project, [u8; 32], IdentityKeypair) {
        let delegator = IdentityKeypair::from_seed(&[3u8; 32]);
        let delegation_seed = [4u8; 32];
        let delegation = IdentityKeypair::from_seed(&delegation_seed);

        let mut project = Project::new("Test".into(), Some(PID.into()));
        project
            .register_member(AI, Member::ai(MemberCapabilities::all_for_ai()))
            .unwrap();
        let mut human = Member::person(MemberCapabilities::All);
        human.verify_key = Some(delegator.public_key().to_hex());
        human.put_delegation(
            AI.to_string(),
            AiDelegationEntry {
                delegation_verifier: delegation.public_key().to_hex(),
                delegation_salt: Some("00".repeat(32)),
                created: chrono::Utc::now(),
                rotated: None,
                grant: None,
                model: None,
            },
        );
        project.register_member(HUMAN, human).unwrap();
        (project, delegation_seed, delegator)
    }

    fn crypt_token(delegator: &IdentityKeypair, seed: &[u8; 32]) -> String {
        let delegation = IdentityKeypair::from_seed(seed);
        let token = create_token(
            TokenSigningKeys {
                delegator,
                delegation: &delegation,
                delegation_seed: seed,
            },
            TokenIssueParams {
                ai_member: AI,
                human: HUMAN,
                project_id: PID,
                ttl: None,
                grant: None,
                job: None,
            },
        );
        encode_token(&token)
    }

    // An app-issued token names the operator by their at-rest member key, not a
    // raw e-mail. In an anonymous project the e-mail matcher finds nothing for
    // it.
    #[test]
    fn a_token_naming_the_operator_by_their_at_rest_key_redeems() {
        let (project, seed, delegator) = project_with_delegation();
        let delegation = IdentityKeypair::from_seed(&seed);
        // The at-rest key is the map key: in open mode it equals the e-mail, in
        // anonymous mode it is the opaque id. Either way it is what the app has
        // in hand when it signs.
        let token = encode_token(&create_token(
            TokenSigningKeys {
                delegator: &delegator,
                delegation: &delegation,
                delegation_seed: &seed,
            },
            TokenIssueParams {
                ai_member: AI,
                human: HUMAN, // the at-rest key of the human member
                project_id: PID,
                ttl: None,
                grant: None,
                job: None,
            },
        ));
        let redeemed = redeem_ai_session(&project, PID, &token).expect("redeems by key");
        assert_eq!(redeemed.member, AI);

        let bogus = encode_token(&create_token(
            TokenSigningKeys {
                delegator: &delegator,
                delegation: &delegation,
                delegation_seed: &seed,
            },
            TokenIssueParams {
                ai_member: AI,
                human: "nobody@example.com",
                project_id: PID,
                ttl: None,
                grant: None,
                job: None,
            },
        ));
        assert!(redeem_ai_session(&project, PID, &bogus).is_err());
    }

    #[test]
    fn a_session_lasts_a_day_or_as_long_as_its_token() {
        let (project, seed, delegator) = project_with_delegation();
        let delegation = IdentityKeypair::from_seed(&seed);
        let issue = |ttl| {
            let token = create_token(
                TokenSigningKeys {
                    delegator: &delegator,
                    delegation: &delegation,
                    delegation_seed: &seed,
                },
                TokenIssueParams {
                    ai_member: AI,
                    human: HUMAN,
                    project_id: PID,
                    ttl,
                    grant: None,
                    job: None,
                },
            );
            (token.claims.expires, encode_token(&token))
        };
        let days = |expires: chrono::DateTime<chrono::Utc>| {
            (expires - chrono::Utc::now() + chrono::Duration::minutes(1)).num_days()
        };
        let life = |redeemed: RedeemedSession| redeemed.token.claims.expires;

        let (expires, month) = issue(Some(chrono::Duration::days(30)));
        let day = redeem_ai_session(&project, PID, &month).unwrap();
        assert_eq!(days(life(day)), 1);
        let whole = redeem_ai_session_for_token_life(&project, PID, &month).unwrap();
        assert_eq!(Some(life(whole)), expires);

        let (_, endless) = issue(None);
        let day = redeem_ai_session(&project, PID, &endless).unwrap();
        assert_eq!(days(life(day)), 1);
        let whole = redeem_ai_session_for_token_life(&project, PID, &endless).unwrap();
        assert!(days(life(whole)) >= 36_500);

        let (_, ended) = issue(Some(chrono::Duration::hours(-1)));
        assert!(redeem_ai_session_for_token_life(&project, PID, &ended).is_err());
    }

    #[test]
    fn crypt_token_redeems_to_a_resolvable_ai_session() {
        let (project, seed, delegator) = project_with_delegation();
        let token = crypt_token(&delegator, &seed);

        let redeemed = redeem_ai_session(&project, PID, &token).unwrap();
        assert_eq!(redeemed.member, AI);
        assert_eq!(redeemed.delegated_by, HUMAN);
        assert!(redeemed.session_env.starts_with("joy_s_"));

        // The env carries the delegation private key (crypt scope), so a
        // job/chat container can open sealed chats as the AI member.
        let (_sid, _eph, deleg) = session::parse_session_env_full(&redeemed.session_env).unwrap();
        assert_eq!(deleg, Some(seed), "crypt scope embeds the delegation key");

        // The session carries the delegated_by claim and passes the
        // live-delegation gate against this project.
        assert_eq!(redeemed.token.claims.delegated_by.as_deref(), Some(HUMAN));
        assert!(crate::identity::token_session_rejection(
            &project,
            &redeemed.token,
            deleg.as_ref()
        )
        .is_none());
    }

    #[test]
    fn redeem_rejected_when_delegation_absent() {
        // A project that knows the AI but carries no delegation for it.
        let mut project = Project::new("Test".into(), Some(PID.into()));
        project
            .register_member(AI, Member::ai(MemberCapabilities::all_for_ai()))
            .unwrap();
        let delegator = IdentityKeypair::from_seed(&[3u8; 32]);
        let token = crypt_token(&delegator, &[4u8; 32]);
        assert!(redeem_ai_session(&project, PID, &token).is_err());
    }
}
