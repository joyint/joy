#!/usr/bin/env bats

load setup

setup_team_project() {
    setup_human_auth
    DEV_OTP=$(joy project member add dev@example.com --capabilities "implement,test,create" --passphrase "$TEST_PASSPHRASE" | extract_otp)
    joy project member add testai --capabilities "implement,review,create" --passphrase "$TEST_PASSPHRASE"
    joy add task "Test item"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Test item" | awk '{print $1}')
}

@test "solo project: all operations allowed" {
    joy init --name "Solo Test"
    joy add task "Solo task"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Solo task" | awk '{print $1}')
    run joy comment "$ITEM_ID" "Solo comment"
    [ "$status" -eq 0 ]
    run joy status "$ITEM_ID" in-progress
    [ "$status" -eq 0 ]
    run joy status "$ITEM_ID" closed
    [ "$status" -eq 0 ]
}

@test "AI member can close items without gate config" {
    setup_team_project
    setup_ai_session testai
    joy status "$ITEM_ID" in-progress
    joy status "$ITEM_ID" review
    run joy status "$ITEM_ID" closed
    [ "$status" -eq 0 ]
}

@test "AI member can submit for review" {
    setup_team_project
    setup_ai_session testai
    joy status "$ITEM_ID" in-progress
    run joy status "$ITEM_ID" review
    [ "$status" -eq 0 ]
}

@test "AI member can start work" {
    setup_team_project
    setup_ai_session testai
    run joy status "$ITEM_ID" in-progress
    [ "$status" -eq 0 ]
}

@test "human lead can close items" {
    setup_team_project
    joy status "$ITEM_ID" in-progress
    joy status "$ITEM_ID" review
    run joy close "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "AI member cannot add project members" {
    setup_team_project
    setup_ai_session testai
    run joy project member add someone@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"cannot perform manage"* ]]
}

@test "AI member cannot set project properties" {
    setup_team_project
    setup_ai_session testai
    run joy project set description "AI edited"
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
}

@test "AI blocked by allow_ai gate on review->closed" {
    setup_team_project
    cat >> .joy/project.yaml << 'EOF'
status_rules:
  review -> closed:
    allow_ai: false
EOF
    setup_ai_session testai
    joy status "$ITEM_ID" in-progress
    joy status "$ITEM_ID" review
    run joy status "$ITEM_ID" closed
    [ "$status" -ne 0 ]
    [[ "$output" == *"gate"* ]]
    [[ "$output" == *"allow_ai"* ]]
}

@test "human not blocked by allow_ai gate" {
    setup_team_project
    cat >> .joy/project.yaml << 'EOF'
status_rules:
  review -> closed:
    allow_ai: false
EOF
    joy status "$ITEM_ID" in-progress
    joy status "$ITEM_ID" review
    run joy close "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "AI allowed on transitions without gate config" {
    setup_team_project
    cat >> .joy/project.yaml << 'EOF'
status_rules:
  new -> open:
    allow_ai: false
EOF
    # new->open is gated, but in-progress->review is not
    setup_ai_session testai
    joy status "$ITEM_ID" in-progress
    run joy status "$ITEM_ID" review
    [ "$status" -eq 0 ]
}

@test "cannot remove the last member with manage capability" {
    setup_team_project
    # test@example.com is the only member with all (=manage) capabilities.
    # Self-remove is blocked first; a different manage member would hit the
    # last-manager guard instead. Either rejection is acceptable here.
    run joy project member rm test@example.com
    [ "$status" -ne 0 ]
    [[ "$output" == *"last member with manage"* ]] \
        || [[ "$output" == *"Cannot remove yourself"* ]]
}

@test "can remove a manager when another manager exists" {
    setup_human_auth
    joy project member add backup@example.com --passphrase "$TEST_PASSPHRASE"
    run joy project member rm backup@example.com
    [ "$status" -eq 0 ]
}

@test "developer without manage cannot add members" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy project member add newbie@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
}

@test "developer without manage cannot delete items" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy rm "$ITEM_ID" --force
    [ "$status" -ne 0 ]
    [[ "$output" == *"delete"* ]]
}

@test "developer with implement can start work" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy status "$ITEM_ID" in-progress
    [ "$status" -eq 0 ]
}

@test "developer with create can add items" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy add task "Dev task"
    [ "$status" -eq 0 ]
}

@test "developer with create can comment" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy comment "$ITEM_ID" "Dev comment"
    [ "$status" -eq 0 ]
}

@test "denied action produces guard.denied event in log" {
    setup_team_project
    setup_ai_session testai
    run joy project set description "AI edit"
    [ "$status" -ne 0 ]
    log_grep -q "guard.denied"
}

@test "warned action produces guard.warned event in log" {
    setup_team_project
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    # Submitting for review needs the Review capability, which dev lacks.
    joy status "$ITEM_ID" in-progress
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy status "$ITEM_ID" review
    [ "$status" -eq 0 ]  # Warn allows but logs
    log_grep -q "guard.warned"
}

@test "unregistered member cannot perform actions" {
    setup_team_project
    # --user always beats git config, so a stranger typing their own address is
    # refused the same way whether or not this repository's git config names
    # anyone.
    run joy auth --user stranger@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]

    # On a machine nobody has named themselves on (no session, and no git config
    # either, since forget_this_device clears both) the write is refused
    # outright rather than credited to whoever worked here last.
    forget_this_device
    run joy comment "$ITEM_ID" "Stranger comment"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
}

@test "joy add is guarded" {
    setup_team_project
    run joy add task "Lead task"
    [ "$status" -eq 0 ]
}

@test "joy edit is guarded" {
    setup_team_project
    run joy edit "$ITEM_ID" --priority high
    [ "$status" -eq 0 ]
}

@test "joy deps add is guarded" {
    setup_team_project
    joy add task "Dep target"
    DEP_ID=$(joy ls 2>/dev/null | grep "Dep target" | awk '{print $1}')
    run joy deps "$ITEM_ID" --add "$DEP_ID"
    [ "$status" -eq 0 ]
}

@test "joy assign is guarded" {
    setup_team_project
    run joy assign "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "joy milestone add is guarded" {
    setup_team_project
    run joy milestone add "Test MS" --date 2026-12-01
    [ "$status" -eq 0 ]
}

@test "joy release create is guarded" {
    setup_team_project
    run joy release create patch
    # May fail for other reasons (no previous version) but NOT for guard
    [[ "$output" != *"guard denied"* ]]
}

@test "joy start shortcut is guarded for AI session" {
    setup_team_project
    setup_ai_session testai
    run joy start "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "joy submit shortcut is guarded for AI session" {
    setup_team_project
    setup_ai_session testai
    joy start "$ITEM_ID"
    run joy submit "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "joy close shortcut works for AI without gate config" {
    setup_team_project
    setup_ai_session testai
    joy start "$ITEM_ID"
    joy submit "$ITEM_ID"
    run joy close "$ITEM_ID"
    [ "$status" -eq 0 ]
}

@test "unauthenticated write blocked when AI members exist" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Auth test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Auth test" | awk '{print $1}')
    # Remove the human session to become unauthenticated. The auth gate asks for
    # the passphrase; with no terminal and none given it refuses, naming both
    # ways.
    joy deauth
    run joy comment "$ITEM_ID" "Should fail"
    [ "$status" -ne 0 ]
    [[ "$output" == *"run \`joy auth\`"* ]]
}

@test "unauthenticated read allowed when AI members exist" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Read test"
    joy deauth
    run joy ls
    [ "$status" -eq 0 ]
    run joy show "$(joy ls 2>/dev/null | grep 'Read test' | awk '{print $1}')"
    [ "$status" -eq 0 ]
}

@test "authenticated human can write when AI members exist" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy add task "Human write test"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Human write" | awk '{print $1}')
    run joy comment "$ITEM_ID" "Human comment"
    [ "$status" -eq 0 ]
}

# An AI whose capabilities do not include the work it is asked to do is refused,
# and the item stays as it was.
@test "an AI without implement is refused when it starts an item" {
    setup_human_auth
    joy project member add testai --capabilities "review,create" --passphrase "$TEST_PASSPHRASE"
    joy add task "Not the AI's to implement"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Not the AI's to implement" | awk '{print $1}')
    setup_ai_session testai

    run joy start "$ITEM_ID"
    [ "$status" -ne 0 ]
    [[ "$output" == *"testai does not have 'implement' capability"* ]]
    ! grep -q "^status: in-progress" .joy/items/"$ITEM_ID"-*.yaml
    log_grep -q "guard.denied"
}

# What an AI member may do is what a person signed. Capabilities written into
# its file by hand count for nothing, and take what it had with them.
@test "an AI member's capabilities changed by hand leave it with none" {
    setup_human_auth
    joy project member add testai --capabilities "review,create" --passphrase "$TEST_PASSPHRASE"
    joy add task "Wanted by the AI"
    ITEM_ID=$(joy ls 2>/dev/null | grep "Wanted by the AI" | awk '{print $1}')
    setup_ai_session testai
    run joy comment "$ITEM_ID" "this I may write"
    [ "$status" -eq 0 ]

    sed_inplace 's/^- review$/- review\n- implement/' "$(member_file testai)"
    run joy start "$ITEM_ID"
    [ "$status" -ne 0 ]
    [[ "$output" == *"changed without a signature"* ]]
    run joy comment "$ITEM_ID" "and now not even this"
    [ "$status" -ne 0 ]
}

# `joy add --status` and `joy edit --validity/--replaced-by` set a status
# without `joy status`; they ask the same check, so an AI without the right is
# refused and nothing is written.
setup_ai_without_review() {
    setup_human_auth
    joy project member add testai --capabilities "create,implement" --passphrase "$TEST_PASSPHRASE"
}

@test "an AI without review cannot create an item as closed" {
    setup_ai_without_review
    setup_ai_session testai
    run joy add task "Born closed" --status closed
    [ "$status" -ne 0 ]
    [[ "$output" == *"review"* ]]
    run joy ls -a
    [[ "$output" != *"Born closed"* ]]
}

@test "an AI without plan cannot create an item as open" {
    setup_ai_without_review
    setup_ai_session testai
    run joy add task "Born open" --status open
    [ "$status" -ne 0 ]
    [[ "$output" == *"plan"* ]]
    run joy ls -a
    [[ "$output" != *"Born open"* ]]
}

@test "an AI cannot create a job as open past the job rules" {
    setup_ai_without_review
    joy add task "Scope item"
    SCOPE_ID=$(joy ls 2>/dev/null | grep "Scope item" | awk '{print $1}')
    setup_ai_session testai
    run joy add job "Born open job" "$SCOPE_ID" --status open
    [ "$status" -ne 0 ]
    run joy ls -a
    [[ "$output" != *"Born open job"* ]]
}

@test "an AI without review cannot close a decision through validity" {
    setup_ai_without_review
    joy add decision "Which way"
    DEC_ID=$(joy ls 2>/dev/null | grep "Which way" | awk '{print $1}')
    setup_ai_session testai
    run joy edit "$DEC_ID" --validity accepted
    [ "$status" -ne 0 ]
    [[ "$output" == *"review"* ]]
    ! grep -q "^status: closed" .joy/items/"$DEC_ID"-*.yaml
}

@test "an AI without review cannot close a decision through replaced-by" {
    setup_ai_without_review
    joy add decision "Which way"
    joy add decision "The better way"
    DEC_ID=$(joy ls 2>/dev/null | grep "Which way" | awk '{print $1}')
    NEW_ID=$(joy ls 2>/dev/null | grep "The better way" | awk '{print $1}')
    setup_ai_session testai
    run joy edit "$DEC_ID" --replaced-by "$NEW_ID"
    [ "$status" -ne 0 ]
    [[ "$output" == *"review"* ]]
    ! grep -q "^status: closed" .joy/items/"$DEC_ID"-*.yaml
}
