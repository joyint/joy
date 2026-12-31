// Copyright (c) 2026 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Reads one running process's argument list as `ps` would:
//! `/proc/<pid>/cmdline` on Linux, `ps` elsewhere on unix (macOS has no
//! `/proc`), PowerShell on Windows (no `/proc`, no `ps`). The cases that call
//! this are unix gated: PowerShell takes hundreds of milliseconds, too slow for
//! the sampler. Until they run on Windows the reader is dead code there and
//! says so, since CI builds with warnings as errors.
#![cfg_attr(windows, allow(dead_code))]

/// One running process's argument list, its arguments separated by
/// single spaces. `None` while the process has not exec'd yet, or once
/// it is gone.
pub fn argv_of(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let text = String::from_utf8_lossy(&raw).replace('\0', " ");
        (!text.trim().is_empty()).then_some(text)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // `-o args=` prints the argument list without header, `-p` names the
        // process, `/bin/ps` is absolute because the cases empty PATH. A pid
        // already gone exits non-zero with nothing, which is `None`.
        let out = joy_test_env::command("/bin/ps")
            .args(["-o", "args=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(windows)]
    {
        // Absolute path because the cases empty PATH. The process object's own
        // command line is what Task Manager shows; a pid that is gone yields an
        // empty answer, which is `None` here.
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        let shell = format!("{root}\\System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        let out = joy_test_env::command(&shell)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &format!("(Get-CimInstance Win32_Process -Filter 'ProcessId={pid}').CommandLine"),
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}
