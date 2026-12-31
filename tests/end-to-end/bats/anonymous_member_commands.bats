#!/usr/bin/env bats
# Member-touching auth commands (`joy auth token add`, `joy project member add
# --with-token`) must work in anonymous mode, where the member map is keyed by
# an opaque id, and no operator e-mail may reach the committed project.yaml.

load setup

TEST_EMAIL="test@example.com"

_anon() {
    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy init --anonymous --name "Secret" >/dev/null
}

@test "auth token add issues a token in an anonymous project" {
    _anon
    joy project member add claude --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy auth token add claude --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"joy_t_"* ]]
    [[ "$output" != *"not a registered project member"* ]]
    [[ "$output" != *"guard denied"* ]]
    run grep -rl "$TEST_EMAIL" .joy/
    [ "$status" -ne 0 ]
}

@test "member add --with-token registers an AI and issues a token in anonymous mode" {
    _anon

    run joy project member add copilot --with-token --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"joy_t_"* ]]

    run env JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project member
    [[ "$output" == *"copilot"* ]]

    run grep -rl "$TEST_EMAIL" .joy/
    [ "$status" -ne 0 ]
}

@test "an AI token issued in anonymous mode redeems and the AI can act" {
    _anon
    joy project member add claude --passphrase "$TEST_PASSPHRASE" >/dev/null
    token=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" | tr -d '"')

    eval "$(joy auth --token "$token")"
    [ -n "$JOY_SESSION" ]

    run joy add task "work from anonymous AI" --session "$JOY_SESSION"
    [ "$status" -eq 0 ]

    # The operator's e-mail must not appear under .joy/, including
    # `delegated-by:` in the item and log: at rest the operator is stored by
    # opaque member id, which MemberRef resolves only for an authorized viewer.
    run grep -rl "$TEST_EMAIL" .joy/
    [ "$status" -ne 0 ]

    run grep -rh "delegated-by:m-" .joy/items
    [ "$status" -eq 0 ]

    # ... and an authorized viewer (members.yaml unlocked) sees the operator
    # e-mail resolved back, never the raw opaque id.
    id=$(joy ls --json 2>/dev/null | grep -oiE '[A-Z]+-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{2}' | head -1)
    run env JOY_PASSPHRASE="$TEST_PASSPHRASE" joy show "$id"
    [ "$status" -eq 0 ]
    [[ "$output" == *"delegated-by:$TEST_EMAIL"* ]]
    [[ "$output" != *"delegated-by:m-"* ]]
}

@test "member add refuses a human member in an anonymous project, without leaking PII" {
    _anon

    # Anonymous human onboarding is not supported: a naive e-mail-keyed insert
    # would write cleartext PII into the committed project.yaml, so
    # register_member refuses it.
    run joy project member add newperson@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    ! members_grep -q "newperson@example.com"
}
