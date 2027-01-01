// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! The keys under which a plugin that signs a person in to a forge keeps the
//! sign-in in `joy:secrets`, and under which a host finds it there.

pub const ACCESS_TOKEN: &str = "access-token";
pub const REFRESH_TOKEN: &str = "refresh-token";
/// When the access token ends, RFC 3339.
pub const EXPIRES_AT: &str = "expires-at";
