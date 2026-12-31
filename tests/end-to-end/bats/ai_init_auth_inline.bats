#!/usr/bin/env bats

load setup

@test "joy ai init bootstraps auth inline on cold start" {
    joy init --name "Test Project" 2>/dev/null
    # No `joy auth init` here; ai init must do it. Tool detection is suppressed
    # so the result does not depend on installed AI binaries. `</dev/null` keeps
    # the `[Y/n]` prompts from blocking on a TTY stdin; empty stdin takes their
    # default Y.
    PATH_OVERRIDE="$(dirname "$JOY_BIN"):/usr/bin:/bin"
    run env PATH="$PATH_OVERRIDE" joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authentication"* ]]
    [[ "$output" == *"Authentication initialized for"* ]]
    [[ "$output" == *"Public key registered"* ]]
    # Persistent indicator: the caller has a verify_key in project.yaml. `joy
    # auth status` is not used: it checks the *session*, which is TTY-bound
    # (identity::check_session) and would not match the non-TTY context.
    members_grep -q "^    verify_key:"
}

@test "joy ai init skips auth section when caller is already authenticated" {
    setup_human_auth
    run joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null
    [ "$status" -eq 0 ]
    [[ "$output" != *"Setting up authentication"* ]]
    [[ "$output" != *"RECOVERY KEY"* ]]
}

@test "joy ai init succeeds in an anonymous project (founder keyed by opaque id)" {
    # In anonymous mode the member map is keyed by an opaque id, so ai init must
    # resolve via member_key_for_email, both when checking the caller's auth and
    # when deriving the founder's keypair to attest a detected AI member.
    joy init --name "Test Project" --anonymous --passphrase "$TEST_PASSPHRASE" 2>/dev/null

    # A stub `copilot` makes AI-tool detection deterministic, so the run also
    # exercises AI member registration (founder's keypair, attestation) whatever
    # AI binaries the host has.
    mkdir -p "$TEST_DIR/fakebin"
    printf '#!/bin/sh\nexit 0\n' > "$TEST_DIR/fakebin/copilot"
    make_program "$TEST_DIR/fakebin/copilot"

    PATH_OVERRIDE="$(dirname "$JOY_BIN"):$TEST_DIR/fakebin:/usr/bin:/bin"
    run env PATH="$PATH_OVERRIDE" joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null
    [ "$status" -eq 0 ]
    [[ "$output" != *"not a registered project member"* ]]
    [[ "$output" != *"Setting up authentication"* ]]
    [[ "$output" == *"copilot"* ]]
    ! members_grep -q "test@example.com"
}

@test "joy ai init fails clearly when nobody on this machine has said who acts" {
    joy init --name "Test Project" 2>/dev/null
    # `forget_this_device` clears the git config `joy init` registered the
    # founder under, so nobody acts, like a fresh clone. Nobody is named on this
    # call either (`--user` would), so it must refuse and say how to settle it.
    forget_this_device
    PATH_OVERRIDE="$(dirname "$JOY_BIN"):/usr/bin:/bin"
    run env PATH="$PATH_OVERRIDE" joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
    [[ "$output" == *"--user <address>"* ]]
    # It refused BEFORE registering anything: no AI member is written by a
    # command that cannot name its attester.
    [ -z "$(first_ai_member)" ]
}
