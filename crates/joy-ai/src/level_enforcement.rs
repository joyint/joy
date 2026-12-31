// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Interaction-level enforcement for `joy ai setup`: says which level a tool is
//! set up with and derives its NATIVE agent mode from it. One-way: a native
//! mode is never parsed back into a level nor persisted in joy data; it exists
//! only in the generated tool config files.
//!
//! The level is the AI member's project maximum: setup artifacts are shared
//! project truth, so what one person allows for themselves does not go in. Chat
//! turns and jobs set their own level on the session.

use joy_core::model::config::InteractionLevel;
use std::path::Path;

/// The level the tool of `member_id` is set up with: what a manager signed for
/// the member; for an unregistered member the level a new AI member starts
/// with; for a member whose signature does not hold, the most careful level.
/// Without member files: the member's own level, else the project default.
pub fn setup_level(root: &Path, member_id: &str) -> InteractionLevel {
    use joy_core::auth::{grants, vouch};
    let Ok(project) = joy_core::store::load_project(root) else {
        return joy_core::store::load_interaction_level_defaults(root).default;
    };
    let member = project.member_by_key(member_id);
    if !grants::applies(&project) {
        return member
            .and_then(|m| m.interaction_level)
            .unwrap_or_else(|| joy_core::store::load_interaction_level_defaults(root).default);
    }
    match member {
        None => vouch::DEFAULT_AI_LEVEL,
        Some(member) => match vouch::verify_maximum(&project, member_id, member) {
            Ok(()) => vouch::maximum_level(member),
            Err(_) => InteractionLevel::Proposing,
        },
    }
}

/// Claude Code native permission mode (`.claude/settings.json`
/// `permissions.defaultMode`). `confirmed` derives `acceptEdits`, not
/// `default`: acceptEdits auto-accepts reversible edits while bash keeps
/// prompting.
pub fn claude_permission_mode(level: InteractionLevel) -> &'static str {
    match level {
        InteractionLevel::Proposing => "plan",
        InteractionLevel::Confirmed => "acceptEdits",
        InteractionLevel::Autonomous => "bypassPermissions",
    }
}

/// Qwen Code native approval mode (`.qwen/settings.json` `approvalMode`).
pub fn qwen_approval_mode(level: InteractionLevel) -> &'static str {
    match level {
        InteractionLevel::Proposing => "plan",
        InteractionLevel::Confirmed => "auto-edit",
        InteractionLevel::Autonomous => "yolo",
    }
}

/// The ACP session-mode ids that mean a given agent mode: the lane picks the
/// first one the agent ADVERTISES in `available_modes` and sets it every turn,
/// so the level reaches the tool itself; an adapter advertising none runs under
/// the host's permission answers alone. The ids are the native strings the
/// setup writers emit.
pub fn session_mode_candidates(mode: joy_chat::model::AgentMode) -> &'static [&'static str] {
    use joy_chat::model::AgentMode;
    match mode {
        AgentMode::Plan => &["plan"],
        AgentMode::AcceptEdits => &["acceptEdits", "auto-edit"],
        AgentMode::Autonomous => &["bypassPermissions", "yolo"],
    }
}

/// The advertised mode id to set for `mode`, if the agent offers one.
pub fn pick_session_mode<'a>(
    advertised: impl IntoIterator<Item = &'a str>,
    mode: joy_chat::model::AgentMode,
) -> Option<&'static str> {
    let offered: Vec<&str> = advertised.into_iter().collect();
    session_mode_candidates(mode)
        .iter()
        .copied()
        .find(|id| offered.contains(id))
}

/// Mistral Vibe native bash-tool permission (`.vibe/config.toml`
/// `[tools.bash] permission`). Vibe's repo config has no plan profile;
/// below `autonomous` every shell command is confirmed by the human.
pub fn vibe_bash_permission(level: InteractionLevel) -> &'static str {
    match level {
        InteractionLevel::Proposing | InteractionLevel::Confirmed => "ask",
        InteractionLevel::Autonomous => "always",
    }
}

/// One-line meaning of a level, shared by the managed-block section.
pub fn level_meaning(level: InteractionLevel) -> &'static str {
    match level {
        InteractionLevel::Autonomous => "work independently, governance gates are the checkpoints",
        InteractionLevel::Confirmed => "work independently, confirm before irreversible actions",
        InteractionLevel::Proposing => "propose, the human decides every step",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joy_core::model::config::InteractionLevel::*;

    #[test]
    fn session_mode_candidates_agree_with_the_setup_writers() {
        use joy_chat::model::AgentMode;
        use InteractionLevel::*;
        for (level, mode) in [
            (Proposing, AgentMode::Plan),
            (Confirmed, AgentMode::AcceptEdits),
            (Autonomous, AgentMode::Autonomous),
        ] {
            let ids = session_mode_candidates(mode);
            assert!(ids.contains(&claude_permission_mode(level)), "{level:?}");
            assert!(ids.contains(&qwen_approval_mode(level)), "{level:?}");
        }
    }

    #[test]
    fn pick_session_mode_takes_what_the_agent_offers_and_nothing_else() {
        use joy_chat::model::AgentMode;
        let claude = ["default", "acceptEdits", "plan", "bypassPermissions"];
        assert_eq!(pick_session_mode(claude, AgentMode::Plan), Some("plan"));
        assert_eq!(
            pick_session_mode(claude, AgentMode::AcceptEdits),
            Some("acceptEdits")
        );
        assert_eq!(
            pick_session_mode(claude, AgentMode::Autonomous),
            Some("bypassPermissions")
        );
        let qwen = ["plan", "auto-edit", "yolo"];
        assert_eq!(pick_session_mode(qwen, AgentMode::Autonomous), Some("yolo"));
        // an adapter without modes: nothing to set, permission answers govern
        assert_eq!(pick_session_mode([], AgentMode::Autonomous), None);
        assert_eq!(pick_session_mode(["chat"], AgentMode::Plan), None);
    }

    #[test]
    fn native_maps_are_one_way_and_total() {
        assert_eq!(claude_permission_mode(Proposing), "plan");
        assert_eq!(claude_permission_mode(Confirmed), "acceptEdits");
        assert_eq!(claude_permission_mode(Autonomous), "bypassPermissions");
        assert_eq!(qwen_approval_mode(Proposing), "plan");
        assert_eq!(qwen_approval_mode(Confirmed), "auto-edit");
        assert_eq!(qwen_approval_mode(Autonomous), "yolo");
        assert_eq!(vibe_bash_permission(Proposing), "ask");
        assert_eq!(vibe_bash_permission(Confirmed), "ask");
        assert_eq!(vibe_bash_permission(Autonomous), "always");
    }

    /// The tool is set up with what a manager signed for the member; a
    /// member that is not there yet starts where a new one starts, and a
    /// level raised by hand sets the tool up as carefully as it gets.
    #[test]
    fn the_setup_level_is_the_signed_maximum() {
        use joy_core::auth::vouch::{self, Occasion};
        use joy_core::auth::IdentityKeypair;
        use joy_core::model::project::{Member, MemberCapabilities};

        let dir = tempfile::tempdir().unwrap();
        joy_core::init::init(joy_core::init::InitOptions {
            root: dir.path().to_path_buf(),
            name: Some("Setup".into()),
            acronym: Some("SU".into()),
            user: Some("dev@example.com".into()),
            language: None,
            host: joy_core::host::HostKind::Background,
            ask: None,
        })
        .unwrap();
        assert_eq!(setup_level(dir.path(), "claude"), vouch::DEFAULT_AI_LEVEL);

        let kp = IdentityKeypair::from_seed(&[9; 32]);
        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("dev@example.com")
            .unwrap()
            .verify_key = Some(kp.public_key().to_hex());
        let mut claude = Member::ai(MemberCapabilities::Specific(
            [(joy_core::model::item::Capability::Plan, Default::default())].into(),
        ));
        claude.interaction_level = Some(Confirmed);
        vouch::sign(
            &project,
            "dev@example.com",
            &kp,
            "claude",
            &mut claude,
            Occasion::New,
        );
        project.register_member("claude", claude).unwrap();
        joy_core::store::save_project(dir.path(), &project).unwrap();
        assert_eq!(setup_level(dir.path(), "claude"), Confirmed);

        let mut project = joy_core::store::load_project(dir.path()).unwrap();
        project
            .member_by_key_mut("claude")
            .unwrap()
            .interaction_level = Some(Autonomous);
        joy_core::store::save_project(dir.path(), &project).unwrap();
        assert_eq!(setup_level(dir.path(), "claude"), Proposing);
    }
}
