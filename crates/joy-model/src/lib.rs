// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The few types everything in Joy shares, in a crate with no ties to a file
//! system, a git repository or an operating system, so `joy-chat` can compile
//! for the browser. `joy-core` re-exports them.

#![forbid(unsafe_code)]

#[cfg(test)]
joy_test_env::isolate!();

pub mod forge_secrets;
pub mod interaction;
pub mod member_ref;
pub mod migrations;
pub mod nodes;

pub use interaction::InteractionLevel;
pub use member_ref::MemberRef;

/// Whether a member id names an AI member. A person is an address, or in an
/// anonymous project an opaque `m-` id (reserved: no name starts with it); an
/// AI member is a name (`claude`). An id in the legacy form not yet cut down on
/// read ([`migrations::ai_member_name`]) counts too, so it is never taken for a
/// person.
pub fn is_ai_member(id: &str) -> bool {
    if migrations::ai_member_name::is_legacy(id) {
        return true;
    }
    // A platform is known by its domain, which has a dot or a port: where only
    // an id is at hand, it is never taken for an AI member.
    let a_domain = id.contains('.') || id.contains(':');
    !id.is_empty() && !id.contains('@') && !id.starts_with("m-") && !a_domain
}

#[cfg(test)]
mod ai_member_ids {
    use super::is_ai_member;

    #[test]
    fn a_name_is_an_ai_member_an_address_and_an_m_id_are_people() {
        for ai in ["claude", "reviewer"] {
            assert!(is_ai_member(ai), "{ai}");
        }
        for person in ["horst@joydev.com", "m-nl6ts2ldoc", "m-abc", ""] {
            assert!(!is_ai_member(person), "{person:?}");
        }
    }
}
