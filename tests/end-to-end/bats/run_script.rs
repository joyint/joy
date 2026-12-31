// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Windows starts no script, and joy starts `gh`, `glab` and `tea` as the .exe
//! they are there. A program a bats case stands in for is this binary copied to
//! `<name>.exe`: it runs the shell script `<name>` beside it with the same
//! arguments (`make_program` in setup.bash). `just test-end-to-end` builds it,
//! on Windows only.

fn main() {
    let script = std::env::current_exe()
        .expect("the path of this program")
        .with_extension("");
    let status = std::process::Command::new("sh")
        .arg(script)
        .args(std::env::args_os().skip(1))
        .status()
        .expect("sh runs the script");
    std::process::exit(status.code().unwrap_or(1));
}
