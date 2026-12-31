#!/usr/bin/env bats
# Acceptance suite for the anonymous privacy mode. Two properties:
#   1. After switching to privacy=anonymous and exercising the project, NO
#      member e-mail appears in any generated .joy file (project.yaml incl. the
#      attestation, items, logs); members.yaml is encrypted.
#   2. Representative outputs (joy log, joy show) resolve a member to the NAME
#      when set, else the e-mail, and never show a raw opaque id (m-...).
#
# `joy project set privacy anonymous` performs the atomic migration. The display
# NAME comes from `git config user.name`, stored in members.yaml; without one it
# falls back to the e-mail.

load setup

TEST_EMAIL="test@example.com"

# Drive a member into the log/assignee fields: create, start (assigns + logs a
# status change), comment.
_exercise_item() {
    local title="${1:-work item}"
    local id
    id=$(joy add task "$title" | grep -oiE '[A-Z]+-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{2}' | head -1)
    joy start "$id" >/dev/null
    joy comment "$id" "in progress" >/dev/null
    joy submit "$id" >/dev/null
    printf '%s' "$id"
}

# Switch the project to anonymous and re-authenticate as the now-anon member
# (the prior session was keyed by the e-mail, whose key is now an opaque id).
_go_anonymous() {
    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project set privacy anonymous >/dev/null
    joy auth --passphrase "$TEST_PASSPHRASE" >/dev/null
}

# Switch back to open and re-authenticate under the restored e-mail key.
_go_open() {
    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project set privacy open >/dev/null
    joy auth --passphrase "$TEST_PASSPHRASE" >/dev/null
}

_emails_present() { grep -rlq "$TEST_EMAIL" .joy/; }

@test "anonymous: no member e-mail appears in any generated .joy file" {
    setup_human_auth
    _go_anonymous
    _exercise_item >/dev/null

    # Recursively scan every .joy artifact. grep -l exits non-zero when no file
    # matches, which is the pass condition. -I is deliberately NOT passed: it
    # would skip the binary encrypted members.yaml, hiding a plaintext leak
    # there.
    run grep -rl "$TEST_EMAIL" .joy/
    [ "$status" -ne 0 ]
}

@test "anonymous: project.yaml carries an email_tag, not the e-mail" {
    setup_human_auth
    _go_anonymous

    run members_grep -q "$TEST_EMAIL"
    [ "$status" -ne 0 ]
    run members_grep -q "email_tag"
    [ "$status" -eq 0 ]
}

# members.yaml `name` is optional and not populated; the resolver's
# name-over-e-mail fallback is unit-tested in joy-core.
@test "anonymous: joy log shows the member NAME when one is set (future: name capture)" {
    skip "name capture deferred; resolver name-over-e-mail fallback covered by joy-core unit tests"
}

@test "anonymous: joy log resolves the actor to the e-mail, never a raw id" {
    setup_human_auth
    _go_anonymous
    id=$(_exercise_item)

    # The viewer resolves ids to e-mails only with their own key; a read command
    # never prompts, so the passphrase is supplied non-interactively.
    run env JOY_PASSPHRASE="$TEST_PASSPHRASE" joy log "$id"
    [ "$status" -eq 0 ]
    [[ "$output" == *"$TEST_EMAIL"* ]]
    [[ "$output" != *"m-"* ]]
}

@test "anonymous: joy show resolves the assignee to the e-mail, never a raw id" {
    setup_human_auth
    _go_anonymous
    id=$(_exercise_item)

    run env JOY_PASSPHRASE="$TEST_PASSPHRASE" joy show "$id"
    [ "$status" -eq 0 ]
    [[ "$output" == *"$TEST_EMAIL"* ]]
    [[ "$output" != *"m-"* ]]
}

@test "journey: e-mails present in open, gone in anonymous, restored, gone again" {
    setup_human_auth
    _exercise_item >/dev/null

    run _emails_present
    [ "$status" -eq 0 ]

    _go_anonymous
    run _emails_present
    [ "$status" -ne 0 ]
    run grep -rlE 'm-[a-z2-7]{10}' .joy/items .joy/logs
    [ "$status" -eq 0 ]

    _exercise_item "second item" >/dev/null
    run _emails_present
    [ "$status" -ne 0 ]

    _go_open
    run _emails_present
    [ "$status" -eq 0 ]

    _go_anonymous
    run _emails_present
    [ "$status" -ne 0 ]
}

@test "anonymous: a multi-member project still authenticates after the switch (frozen attestation)" {
    setup_human_auth
    DEV_OTP=$(joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE" | extract_otp)
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"

    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project set privacy anonymous >/dev/null

    # Founder re-authenticates: the attestation signature must verify over the
    # real e-mail (email_for), even though project.yaml now stores an id.
    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authenticated as test@example.com"* ]]

    # The co-member names themselves by address, and the anonymous member map
    # matches it back to their opaque id.
    run joy auth --user dev@example.com --passphrase "$DEV_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authenticated as dev@example.com"* ]]

    run members_grep -cE 'test@example|dev@example'
    [ "$output" = "0" ]
}

@test "anonymous: adding an AI member after the switch keeps project.yaml e-mail-free" {
    # Registering a member in an anonymous project must resolve the founder via
    # the privacy-aware member key, not a direct members.get(email) lookup: the
    # map is keyed by an opaque id, so a direct lookup fails to find the founder
    # when deriving the keypair for the attestation and records the founder's
    # cleartext e-mail as attester, leaking it into the committed project.yaml.
    setup_human_auth
    _go_anonymous

    run joy project member add copilot --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" != *"not a registered project member"* ]]

    run env JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project member
    [[ "$output" == *"copilot"* ]]

    # the founder's e-mail never appears anywhere under .joy/, in particular not
    # as the attester inside project.yaml's attestation block.
    run grep -rl "$TEST_EMAIL" .joy/
    [ "$status" -ne 0 ]
}

@test "anonymous: erase severs id->e-mail resolution but keeps the audit trail (GDPR Art. 17)" {
    setup_human_auth
    DEV_OTP=$(joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE" | extract_otp)
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project set privacy anonymous >/dev/null
    joy auth --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy project
    [[ "$output" == *"dev@example.com"* ]]

    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project member erase dev@example.com

    run joy project
    [[ "$output" != *"dev@example.com"* ]]
    # But both members keep their files (audit trail intact).
    run bash -c "ls .joy/members | grep -cE '^m-[a-z2-7]{10}\.yaml$'"
    [ "$output" -ge 2 ]
}

@test "anonymous: switching to anonymous requires the manage capability" {
    setup_human_auth
    setup_ai_session testai
    run joy project set privacy anonymous
    [ "$status" -ne 0 ]
    [[ "$output" == *"cannot perform manage"* ]]
}
