#!/usr/bin/env bats
# Every way an AI member must be denied a write must be covered here.

load setup

@test "AI write denied without JOY_SESSION env var" {
    setup_human_auth
    joy add task "Target"
    ITEM=$(joy ls 2>/dev/null | grep Target | awk '{print $1}')

    setup_ai_session testai
    unset JOY_SESSION

    # The human session may still be valid. Without JOY_SESSION the actor is NOT
    # recognised as the AI, so any comment that does land must not be attributed
    # to testai.
    joy comment "$ITEM" "should not write" 2>/dev/null || true
    ! grep -q "author: testai" .joy/items/${ITEM}-*.yaml
}

@test "AI write denied when JOY_SESSION carries a bogus session id" {
    setup_human_auth
    joy add task "Target"
    ITEM=$(joy ls 2>/dev/null | grep Target | awk '{print $1}')

    setup_ai_session testai
    bogus="joy_s_$(printf 'A%.0s' {1..64})"
    JOY_SESSION="$bogus" joy comment "$ITEM" "should not be ai" 2>/dev/null || true
    ! grep -q "author: testai" .joy/items/${ITEM}-*.yaml
}

@test "AI write denied after delegation rotation" {
    setup_human_auth
    joy add task "Target"
    ITEM=$(joy ls 2>/dev/null | grep Target | awk '{print $1}')

    setup_ai_session testai
    AI_SESSION="$JOY_SESSION"
    unset JOY_SESSION

    joy ai rotate testai --passphrase "$TEST_PASSPHRASE" >/dev/null

    # The OLD AI session is bound to the previous delegation key and must not
    # authenticate the AI.
    export JOY_SESSION="$AI_SESSION"
    joy comment "$ITEM" "post-rotation write" 2>/dev/null || true
    ! grep -q "author: testai" .joy/items/${ITEM}-*.yaml
}

@test "AI write denied when token is for a different project" {
    setup_human_auth
    joy add task "Target"
    ITEM=$(joy ls 2>/dev/null | grep Target | awk '{print $1}')
    joy project member add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    OTHER_TOKEN=$(joy auth token add testai --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')

    SECOND_DIR="$(mktemp -d)"
    cd "$SECOND_DIR"
    git init --quiet
    git config user.email "test@example.com"
    git config user.name "Test User"
    setup_human_auth                       # different project, same OS user
    joy project member add testai --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy auth --token "$OTHER_TOKEN"
    [ "$status" -ne 0 ]
    cd "$TEST_DIR"
}

@test "AI session is single-shell-bound: sibling shell does not act as AI" {
    setup_human_auth
    joy add task "Target"
    ITEM=$(joy ls 2>/dev/null | grep Target | awk '{print $1}')

    setup_ai_session testai
    SAVED="$JOY_SESSION"
    unset JOY_SESSION

    # Sibling shell: the write may succeed as the human, but must not be
    # attributed to the AI.
    joy comment "$ITEM" "sibling shell" 2>/dev/null || true
    ! grep -q "author: testai" .joy/items/${ITEM}-*.yaml

    export JOY_SESSION="$SAVED"
    run joy comment "$ITEM" "original shell"
    [ "$status" -eq 0 ]
    grep -q "author: testai" .joy/items/${ITEM}-*.yaml
}
