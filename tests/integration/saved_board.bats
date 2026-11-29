#!/usr/bin/env bats
# Saved boards in .joy/config/boards: add, ls, show, edit, rm, share,
# unshare, --pin and who may do what (JOY-02E8-AC).

load setup

board_id() {
    joy board ls --json | jq -r --arg n "$1" '.data.boards[] | select(.name == $n) | .id' | head -1
}

@test "joy board add creates one file under .joy/config/boards" {
    setup_human_auth
    run joy board add "By tag" --attribute tag --values ui,api
    [ "$status" -eq 0 ]
    [[ "$output" == *"TP-BD-01-"* ]]
    ls .joy/config/boards/TP-BD-01-*-by-tag.yaml
    run grep -c '@' .joy/config/boards/TP-BD-01-*-by-tag.yaml
    [ "$output" = "0" ]
}

@test "joy board add needs an attribute and refuses the name of a fixed board" {
    setup_human_auth
    run joy board add "No attribute"
    [ "$status" -ne 0 ]
    run joy board add kanban --attribute tag
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board add "Bad" --attribute status --values open,done
    [ "$status" -ne 0 ]
}

@test "joy board ls lists fixed boards first and the ID first" {
    setup_human_auth
    joy board add "Mine" --attribute priority
    run joy board ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"kanban"*"fixed"* ]]
    [[ "$output" == *"TP-BD-01-"*"Mine"*"priority"*"own"* ]]
}

@test "joy board ls --json emits fixed and saved boards" {
    setup_human_auth
    joy board add "Mine" --attribute tag
    run joy board ls --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.version == 1 and .data.total == 5' >/dev/null
    echo "$output" | jq -e '.data.boards[0] | (.id == null and .name == "kanban" and .whose == "fixed")' >/dev/null
    echo "$output" | jq -e '.data.boards[4] | (.name == "Mine" and .whose == "own" and .members == 1)' >/dev/null
}

@test "joy board show draws a saved board by ID and by name" {
    setup_human_auth
    joy add task "Tagged" --tags ui
    joy board add "By tag" --attribute tag --values ui,api
    ID=$(board_id "By tag")
    run joy board show "$ID" --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e ".data.id == \"$ID\" and .data.board == \"By tag\" and .data.group_by == \"tag\"" >/dev/null
    echo "$output" | jq -e '[.data.groups[].value] == ["ui","api"]' >/dev/null
    echo "$output" | jq -e '.data.groups[0].count == 1' >/dev/null
    run joy board show "by tag" --json
    [ "$status" -eq 0 ]
}

@test "a name that fits several boards lists their IDs and asks for one" {
    setup_human_auth
    joy board add "Sprint" --attribute tag
    joy board add "Sprint" --attribute type
    run joy board show Sprint
    [ "$status" -ne 0 ]
    [[ "$output" == *"TP-BD-01-"* && "$output" == *"TP-BD-02-"* ]]
    [[ "$output" == *"give one ID"* ]]
}

@test "an unknown board says so and lists what the caller sees" {
    setup_human_auth
    run joy board show nothing-here
    [ "$status" -ne 0 ]
    [[ "$output" == *"unknown board"* ]]
    [[ "$output" == *"kanban"* ]]
}

@test "--pin writes the filter into the board, without it the filter is for the call" {
    setup_human_auth
    joy add task "Open one"
    joy add task "New one"
    joy approve "$(joy ls 2>/dev/null | grep 'Open one' | awk '{print $1}')" >/dev/null
    joy board add "By priority" --attribute priority
    ID=$(board_id "By priority")
    run joy board show "$ID" -s open --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
    run grep -c "status" .joy/config/boards/*.yaml
    [ "$output" = "0" ]
    run joy board show "$ID" -s open --pin --json
    [ "$status" -eq 0 ]
    grep -q "status" .joy/config/boards/*.yaml
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "a fixed board cannot be pinned, edited, shared or removed" {
    setup_human_auth
    run joy board show kanban -s open --pin
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board edit kanban --name x
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board share kanban test@example.com
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board rm kanban --force
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
}

@test "joy board edit changes the board and renames its file" {
    setup_human_auth
    joy board add "Old" --attribute tag
    ID=$(board_id "Old")
    run joy board edit "$ID" --name "New" --attribute type --direction below --nesting by-parent --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.name == "New" and .data.attribute == "type" and .data.direction == "below" and .data.nesting == "by-parent"' >/dev/null
    ls .joy/config/boards/*-new.yaml
    [ ! -e .joy/config/boards/*-old.yaml ]
    run joy board edit "$ID"
    [[ "$output" == *"Nothing to change"* ]]
    run joy board edit "$ID" --tag ui
    [ "$status" -ne 0 ]
    [[ "$output" == *"--pin"* ]]
}

@test "joy board rm asks and --force skips the question" {
    setup_human_auth
    joy board add "Gone" --attribute tag
    ID=$(board_id "Gone")
    run bash -c "echo n | joy board rm $ID"
    [[ "$output" == *"Cancelled"* ]]
    [ -n "$(ls .joy/config/boards)" ]
    run joy board rm "$ID" --force --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.name == "Gone"' >/dev/null
    [ -z "$(ls .joy/config/boards 2>/dev/null)" ]
}

@test "share and unshare: members only, and the last member stays" {
    setup_human_auth
    joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy board add "Pair" --attribute tag
    ID=$(board_id "Pair")
    run joy board share "$ID" dev@example.com
    [ "$status" -eq 0 ]
    run joy board ls
    [[ "$output" == *"shared with 2"* ]]
    run joy board share "$ID" nobody@example.com
    [ "$status" -ne 0 ]
    run joy board unshare "$ID" dev@example.com
    [ "$status" -eq 0 ]
    run joy board unshare "$ID" "$FOUNDER_EMAIL"
    [ "$status" -ne 0 ]
    [[ "$output" == *"last member"* ]]
}

@test "a board of another member is not seen, everyone needs manage" {
    setup_human_auth
    DEV_OTP=$(joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" | extract_otp)
    joy board add "Private" --attribute tag
    ID=$(board_id "Private")
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy board show "$ID"
    [ "$status" -ne 0 ]
    [[ "$output" == *"unknown board"* ]]
    run joy board edit "$ID" --name x
    [ "$status" -ne 0 ]
    run joy board add "Mine too" --attribute tag --everyone
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
    act_as_founder
    run joy board edit "$ID" --everyone
    [ "$status" -eq 0 ]
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy board show "$ID" --json
    [ "$status" -eq 0 ]
    # Read yes, write no: only the members change it.
    run joy board edit "$ID" --name x
    [ "$status" -ne 0 ]
    [[ "$output" == *"member of this board"* ]]
}

@test "joy and joy ls work in a project that has saved boards" {
    setup_human_auth
    joy board add "Mine" --attribute tag
    run joy ls
    [ "$status" -eq 0 ]
    run joy board
    [ "$status" -eq 0 ]
}
