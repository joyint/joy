// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Runs the command it is given out of reach of this person's credentials, for
//! tests that are no Rust: `without-key-store bats <files>`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut words = std::env::args_os().skip(1);
    let Some(program) = words.next() else {
        eprintln!("usage: without-key-store <command>");
        return ExitCode::from(2);
    };
    if let Err(error) = joy_test_env::key_store::close() {
        eprintln!("the kernel's keys stay in reach: {error}");
        return ExitCode::FAILURE;
    }
    let status = joy_process::command(program)
        .args(words)
        .env("KEY_STORE_CLOSED", "1")
        .env("DBUS_SESSION_BUS_ADDRESS", joy_test_env::NO_SESSION_BUS)
        .status();
    match status {
        Ok(status) => ExitCode::from(status.code().and_then(|c| c.try_into().ok()).unwrap_or(1)),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
