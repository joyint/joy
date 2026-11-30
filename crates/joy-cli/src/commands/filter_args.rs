// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Shared filter flags for listing views (ls, board, roadmap).
//!
//! Defined once and embedded into each view's argument struct via
//! `#[command(flatten)]`. The CLI-side struct here is the only place
//! that knows about clap; the options are handed to joy-core in words
//! ([`FilterWords`]) and read there, as the platform and the desktop read
//! theirs.

use std::path::Path;

use anyhow::{anyhow, Result};
use clap::Args;

use joy_core::board_ops::{filter_spec, FilterWords};
use joy_core::filter::FilterSpec;
use joy_core::identity;
use joy_core::store;

#[derive(Args, Default, Clone)]
pub struct FilterArgs {
    /// Filter by ancestor item ID (item + descendants)
    #[arg(long)]
    pub parent: Option<String>,

    /// Type: epic|story|task|bug|rework|decision|idea (CSV for multi-value)
    #[arg(short = 'T', long = "type", value_delimiter = ',')]
    pub item_type: Vec<String>,

    /// Status: new|open|in-progress|review|closed|deferred (CSV for multi-value)
    #[arg(short, long, value_delimiter = ',')]
    pub status: Vec<String>,

    /// Priority: low|medium|high|critical|extreme (CSV for multi-value)
    #[arg(short, long, value_delimiter = ',')]
    pub priority: Vec<String>,

    /// Filter by member (CSV; tokens: me, none, unassigned, *).
    #[arg(
        short = 'm',
        long,
        value_delimiter = ',',
        add = clap_complete::engine::ArgValueCompleter::new(crate::complete::complete_member),
    )]
    pub members: Vec<String>,

    /// Only items assigned to me (alias for --members me).
    #[arg(long)]
    pub mine: bool,

    /// Filter by milestone ID (includes items inheriting from parent)
    #[arg(short = 'M', long)]
    pub milestone: Option<String>,

    /// Filter by tag
    #[arg(long)]
    pub tag: Option<String>,

    /// Filter by version tag
    #[arg(short = 'v', long)]
    pub version: Option<String>,

    /// Created in a span: FROM..TO (dates or words like yesterday, +3d) or a duration like 7d, 2w
    #[arg(long, value_name = "SPAN")]
    pub created: Option<String>,

    /// Changed in a span: FROM..TO (dates or words like yesterday, +3d) or a duration like 7d, 2w
    #[arg(long, value_name = "SPAN")]
    pub updated: Option<String>,

    /// Starting in a span: FROM..TO (dates or words like yesterday, +3d) or a duration like 7d, 2w
    #[arg(long, value_name = "SPAN")]
    pub from: Option<String>,

    /// Ending in a span: FROM..TO (dates or words like yesterday, +3d) or a duration like 7d, 2w
    #[arg(long, value_name = "SPAN")]
    pub until: Option<String>,

    /// Show only blocked items
    #[arg(short, long)]
    pub blocked: bool,
}

impl FilterArgs {
    /// True if no filter option was given.
    pub fn is_empty(&self) -> bool {
        self.parent.is_none()
            && self.item_type.is_empty()
            && self.status.is_empty()
            && self.priority.is_empty()
            && self.members.is_empty()
            && !self.mine
            && self.milestone.is_none()
            && self.tag.is_none()
            && self.version.is_none()
            && self.created.is_none()
            && self.updated.is_none()
            && self.from.is_none()
            && self.until.is_none()
            && !self.blocked
    }

    /// The options as joy-core's board calls take them, in words: `--mine`
    /// is the member `me`.
    pub fn words(&self) -> FilterWords {
        let mut members = self.members.clone();
        if self.mine {
            members.push("me".to_string());
        }
        FilterWords {
            parent: self.parent.clone(),
            item_type: self.item_type.clone(),
            status: self.status.clone(),
            priority: self.priority.clone(),
            members,
            milestone: self.milestone.clone(),
            tag: self.tag.clone(),
            version: self.version.clone(),
            created: self.created.clone(),
            updated: self.updated.clone(),
            from: self.from.clone(),
            until: self.until.clone(),
            blocked: self.blocked,
            jobs: false,
        }
    }

    /// The options as the shared filter, read by joy-core. `include_closed`
    /// controls the FilterSpec.all field: views with different "show closed
    /// by default" policies pass it themselves. `root` is needed only when
    /// `--mine` or `me` asks who the caller is.
    pub fn to_spec(&self, root: &Path, include_closed: bool) -> Result<FilterSpec> {
        let words = self.words();
        let project = store::load_project(root)?;
        let caller = if words.wants_me() {
            let identity = identity::resolve_identity(root).map_err(|e| anyhow!("{e}"))?;
            Some(identity.member.id().to_string())
        } else {
            None
        };
        let mut spec =
            filter_spec(&words, &project, caller.as_deref()).map_err(|e| anyhow!(e.message))?;
        spec.all = include_closed;
        Ok(spec)
    }
}
