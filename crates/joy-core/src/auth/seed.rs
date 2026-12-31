// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Wrapped-seed identity helpers. The implementation lives in joy-crypt (the
//! pure, wasm-portable crypto crate) so browser clients run the exact same
//! derivation; joy-core re-exports it here.

pub use joy_crypt::seed::{
    unwrap_seed_with_passphrase, unwrap_seed_with_recovery, wrap_seed_for_migration,
    wrap_seed_with_passphrase, wrap_seed_with_recovery, RecoveryKey, Seed,
};
