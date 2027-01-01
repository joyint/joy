// Copyright (c) 2027 Joydev GmbH (joydev.com)
// SPDX-License-Identifier: MIT

//! Linux keeps the credentials of a person in the kernel as well, for every
//! process of that person and whatever its environment says.

/// Lets this thread and everything it starts do without the kernel's keys:
/// each call that reaches them fails.
#[cfg(target_os = "linux")]
pub fn close() -> std::io::Result<()> {
    use libc::{
        sock_filter, BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W, SECCOMP_RET_ALLOW,
        SECCOMP_RET_ERRNO,
    };
    let step = |code: u32, jt: u8, jf: u8, k: u32| sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let refuse = SECCOMP_RET_ERRNO | libc::EPERM as u32;
    let is = |call: libc::c_long, to: u8| step(BPF_JMP | BPF_JEQ | BPF_K, to, 0, call as u32);
    let mut steps = [
        step(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0),
        is(libc::SYS_add_key, 3),
        is(libc::SYS_request_key, 2),
        is(libc::SYS_keyctl, 1),
        step(BPF_RET | BPF_K, 0, 0, SECCOMP_RET_ALLOW),
        step(BPF_RET | BPF_K, 0, 0, refuse),
    ];
    let filter = libc::sock_fprog {
        len: steps.len() as u16,
        filter: steps.as_mut_ptr(),
    };
    // SAFETY: both calls only change this thread; the filter outlives the call.
    let done = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0
            && libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &filter) == 0
    };
    match done {
        true => Ok(()),
        false => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
pub fn close() -> std::io::Result<()> {
    Ok(())
}
