#!/usr/bin/env bats
# JSON output for joy board (JOY-0125-80, ADR-036 §1).

load setup

@test "joy board --json emits all status groups" {
    joy init --name "Test" --acronym TST
    joy add task "T1"

    run joy board --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.version == 1' >/dev/null
    echo "$output" | jq -e '.data.board == "kanban" and .data.group_by == "status"' >/dev/null
    echo "$output" | jq -e '.data.groups | length == 6' >/dev/null
    echo "$output" | jq -e '[.data.groups[].value] == ["new","open","in-progress","review","closed","deferred"]' >/dev/null
}

@test "joy board --json puts items in their status group" {
    joy init --name "Test" --acronym TST
    joy auth init --passphrase "$TEST_PASSPHRASE" >/dev/null 2>&1
    joy add task "Active"
    joy add task "Done"
    DONE_ID=$(joy ls 2>/dev/null | grep "Done" | awk '{print $1}')
    joy close "$DONE_ID" >/dev/null 2>&1

    run joy board --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups[] | select(.value == "new") | .count == 1' >/dev/null
    echo "$output" | jq -e '.data.groups[] | select(.value == "closed") | (.count == 1 and .closed == 1 and .open == 0)' >/dev/null
    echo "$output" | jq -e '.data.groups[] | select(.value == "new") | .items[0].title == "Active"' >/dev/null
}

@test "joy board --json on empty project is a valid envelope" {
    joy init --name "Test" --acronym TST
    run joy board --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.version == 1' >/dev/null
    echo "$output" | jq -e '[.data.groups[].count] == [0,0,0,0,0,0]' >/dev/null
}
