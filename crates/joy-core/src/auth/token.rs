// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! AI delegation tokens, re-exported from the wasm-portable `joy-token` crate
//! so CLI, platform and browser share one implementation.
//! `joy_token::TokenError` maps into [`crate::error::JoyError`] in
//! `crate::error`.

pub use joy_token::token::*;
