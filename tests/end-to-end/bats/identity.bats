#!/usr/bin/env bats

load setup

@test "AI session sets comment author to AI member" {
    setup_human_auth
    joy add task "Test item"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Test item" | awk '{print $1}')
    setup_ai_session testai
    joy comment "$ITEM_ID" "AI comment"
    grep -q "author: testai" .joy/items/*.yaml
}

@test "AI session shows delegated-by in event log" {
    setup_human_auth
    joy add task "Log test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Log test" | awk '{print $1}')
    setup_ai_session testai
    joy comment "$ITEM_ID" "Delegated action"
    log_grep -q "testai delegated-by:test@example.com"
}

@test "AI session sets comment author" {
    setup_human_auth
    joy add task "Author flag test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Author flag" | awk '{print $1}')
    setup_ai_session testai
    joy comment "$ITEM_ID" "Via session"
    grep -q "author: testai" .joy/items/*.yaml
}

@test "unregistered member rejected" {
    setup_human_auth
    joy add task "Reject test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Reject test" | awk '{print $1}')
    # --user always beats git config, so somebody the project does not know is
    # turned away regardless of what this repository's git config says.
    run joy auth --user nobody@invalid.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]

    # On a machine nobody has named themselves on (forget_this_device clears the
    # session state and this checkout's git config) the write is refused too,
    # instead of being credited to the last person here.
    forget_this_device
    run joy comment "$ITEM_ID" "Should fail"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
}

@test "AI member blocked from manage actions" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    # Guard blocks an AI from manage even with capabilities: all
    setup_ai_session testai
    run joy project member add someone@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"cannot perform manage"* ]]
}

@test "AI session works on add command" {
    setup_human_auth
    setup_ai_session testai
    run joy add task "Created by AI"
    [ "$status" -eq 0 ]
    log_grep -q "testai delegated-by:test@example.com"
}

@test "AI session works on status command" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Status test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Status test" | awk '{print $1}')
    setup_ai_session testai
    run joy status "$ITEM_ID" in-progress
    [ "$status" -eq 0 ]
    log_grep -q "testai delegated-by:test@example.com"
}

@test "AI session works on assign command" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Assign test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Assign test" | awk '{print $1}')
    setup_ai_session testai
    run joy assign "$ITEM_ID"
    [ "$status" -eq 0 ]
    grep -q "member: testai" .joy/items/*.yaml
}

@test "AI session shows delegated-by in event log on comment" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Delegation test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Delegation test" | awk '{print $1}')
    setup_ai_session testai
    joy comment "$ITEM_ID" "Via session"
    log_grep -q "testai delegated-by:test@example.com"
}

@test "no warning on read-only commands with AI members" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Read-only test"
    run joy ls
    [ "$status" -eq 0 ]
    [[ "$output" != *"AI members"* ]]
}

@test "no warning on joy show with AI members" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Show test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Show test" | awk '{print $1}')
    run joy show "$ITEM_ID"
    [ "$status" -eq 0 ]
    [[ "$output" != *"AI members"* ]]
}

@test "AI session works via JOY_SESSION after eval" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Session handle test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Session handle" | awk '{print $1}')
    setup_ai_session testai
    run joy comment "$ITEM_ID" "Via JOY_SESSION"
    [ "$status" -eq 0 ]
    grep -q "author: testai" .joy/items/*.yaml
}

@test "AI without JOY_SESSION is not identified as AI" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "No session test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "No session" | awk '{print $1}')
    AI_TOKEN=$(joy auth token add testai --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')
    joy auth --token "$AI_TOKEN" >/dev/null 2>&1
    joy comment "$ITEM_ID" "As human"
    ! grep -q "author: testai" .joy/items/*.yaml
}

@test "AI cannot impersonate another AI member" {
    setup_human_auth
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    joy project member add vibe --passphrase "$TEST_PASSPHRASE"
    joy add task "Impersonation test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Impersonation" | awk '{print $1}')
    CLAUDE_TOKEN=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')
    eval $(joy auth --token "$CLAUDE_TOKEN")
    CLAUDE_SESSION="$JOY_SESSION"
    VIBE_TOKEN=$(joy auth token add vibe --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')
    eval $(joy auth --token "$VIBE_TOKEN")
    JOY_SESSION="$CLAUDE_SESSION" joy comment "$ITEM_ID" "From Claude session"
    grep -q "author: claude" .joy/items/*.yaml
}

@test "expired AI session rejected" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Expiry test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Expiry test" | awk '{print $1}')
    setup_ai_session testai
    SESSION_FILE=$(find "$XDG_STATE_HOME/joy/sessions" -name "*.json" -newer .joy/project.yaml | head -1)
    if [ -n "$SESSION_FILE" ]; then
        sed_inplace 's/"expires": *"[^"]*"/"expires": "2020-01-01T00:00:00Z"/' "$SESSION_FILE"
        # An expired session authenticates nobody: not the AI, and not the
        # person who signed in on this machine either. A process that carries
        # JOY_SESSION never falls back to a human session, so the write is
        # refused and the AI is told why.
        run joy comment "$ITEM_ID" "Should not be AI"
        [ "$status" -ne 0 ]
        [[ "$output" == *"JOY_SESSION is no longer valid"* ]]
        ! grep -q "Should not be AI" .joy/items/*.yaml
    fi
}

@test "human session with TTY not usable from different context" {
    if on_windows; then skip "a session is bound to no console on Windows (JOY-031C-6C)"; fi
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "TTY isolation test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "TTY isolation" | awk '{print $1}')
    pty_run "joy auth --passphrase '$TEST_PASSPHRASE'"
    # Outside the PTY the human session TTY does not match, so the caller is
    # unauthenticated; with no terminal and no passphrase the auth gate refuses,
    # naming both ways.
    run joy comment "$ITEM_ID" "Should fail"
    [ "$status" -ne 0 ]
    [[ "$output" == *"run \`joy auth\`"* ]]
}
