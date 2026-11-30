#!/usr/bin/env bats
# JSON output for joy status (start/submit/close/reopen) (JOY-0134-67, ADR-036 §1).

load setup

@test "joy start --json emits a transition payload" {
    setup_human_auth
    joy add task "Work"
    ID=$(joy ls 2>/dev/null | grep Work | awk '{print $1}')
    run joy start "$ID" --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e ".data.id == \"$ID\"" >/dev/null
    echo "$output" | jq -e '.data.from == "new"' >/dev/null
    echo "$output" | jq -e '.data.to == "in-progress"' >/dev/null
    echo "$output" | jq -e '.data | has("auto_closed") | not' >/dev/null
}

@test "closing the last child leaves the parent as it is" {
    setup_human_auth
    joy add task "Parent"
    PARENT=$(joy ls 2>/dev/null | grep Parent | awk '{print $1}')
    joy add task "Child" --parent "$PARENT"
    CHILD=$(joy ls 2>/dev/null | grep Child | awk '{print $1}')

    run joy close "$CHILD" --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.id == "'"$CHILD"'" and .data.to == "closed"' >/dev/null
    echo "$output" | jq -e '.data | has("auto_closed") | not' >/dev/null

    # The parent is exactly what it was: new, not touched, no log entry.
    run joy show "$PARENT" --json
    echo "$output" | jq -e '.data.status == "new"' >/dev/null
    run joy log --item "$PARENT"
    [[ "$output" != *"status_changed"* ]]
    run joy close "$PARENT"
    [ "$status" -eq 0 ]
}

@test "closing the last child in text prints one transition and no cascade" {
    setup_human_auth
    joy add task "Parent"
    PARENT=$(joy ls 2>/dev/null | grep Parent | awk '{print $1}')
    joy add task "Child" --parent "$PARENT"
    CHILD=$(joy ls 2>/dev/null | grep Child | awk '{print $1}')
    run joy close "$CHILD"
    [ "$status" -eq 0 ]
    [[ "$output" != *"all children closed"* ]]
    [ "$(echo "$output" | grep -c -- '->')" -eq 1 ]
}
