#!/usr/bin/env bats
# joy ai init signs what each AI member may do, as joy project member add does;
# without that signature an AI member's capabilities would be whatever its file
# says.

load setup

# Fake claude+copilot on PATH so the AI-tool detector finds something during
# these tests.
setup_fake_ai_tools() {
    BIN_DIR="$TEST_DIR/fake-bin"
    mkdir -p "$BIN_DIR"
    for cmd in claude copilot; do
        printf '#!/bin/sh\nexit 0\n' > "$BIN_DIR/$cmd"
        make_program "$BIN_DIR/$cmd"
    done
    PATH="$BIN_DIR:$PATH"
}

@test "joy ai init signs what a new AI member may do" {
    setup_human_auth
    setup_fake_ai_tools

    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null 2>/dev/null

    # The member's file carries the signature of the person acting, and the
    # level that was signed with the capabilities.
    local file
    file="$(member_file claude)"
    grep -q "^granted:" "$file"
    grep -q "  by: test@example.com" "$file"
    grep -q "^level: " "$file"
    # An AI member is brought in by a delegation, not by an invitation.
    ! grep -q "^origin:" "$file"
}

@test "AI member attestation has no enrollment_verifier (no OTP)" {
    setup_human_auth
    setup_fake_ai_tools

    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null 2>/dev/null

    # AI members authenticate via delegation tokens, not OTP redemption. Their
    # entry carries no enrollment_verifier.
    ! members_grep -q "enrollment_verifier:"
}

@test "joy ai init fails fast when no passphrase available and a member needs attestation" {
    setup_human_auth
    setup_fake_ai_tools

    # The session `auth init` made carries the seed (auth gate), so it is ended
    # first: with no session, no --passphrase and no terminal the gate must
    # refuse rather than write an unattested member.
    joy deauth
    run joy ai init </dev/null 2>&1
    [ "$status" -ne 0 ]
    [[ "$output" == *"run \`joy auth\`"* ]]
    ! members_grep -q "claude"
}

@test "joy ai init does not prompt for passphrase when no new members are added" {
    setup_human_auth
    setup_fake_ai_tools

    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null 2>/dev/null

    # A second run has nothing new to register: derive_acting_keypair is never
    # called, so --passphrase is unnecessary.
    run joy ai init </dev/null 2>/dev/null
    [ "$status" -eq 0 ]
}
