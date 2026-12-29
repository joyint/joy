#!/usr/bin/env bats
# Chaining (JOY-02E1-10): a command that makes or changes one item hands
# its ID to the command behind it, `joy add task "X" | joy start`. Only
# the ID goes through the pipe; what joy says stays on the screen.

load setup

status_of() {
    joy show "$1" --json | jq -r '.data.status'
}

only_id() {
    joy ls --all --json | jq -r '.data.items[0].id'
}

@test "joy add hands the new item to joy start" {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Chained" 2>/dev/null | joy start >/dev/null 2>&1
    [ "$(status_of "$(only_id)")" = "in-progress" ]
}

@test "through the pipe goes the ID alone, what joy says stays on the screen" {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Said" > out 2> err
    ID=$(only_id)
    [ "$(cat out)" = "$ID" ]
    grep -q "Created $ID Said" err
}

@test "a status change hands the item on: three commands in a row" {
    joy init --name "T" >/dev/null 2>&1
    joy add bug "Three" 2>/dev/null | joy start 2>/dev/null | joy submit > out 2> err
    ID=$(only_id)
    [ "$(status_of "$ID")" = "review" ]
    [ "$(cat out)" = "$ID" ]
    grep -q "$ID in-progress -> review" err
}

@test "joy edit takes the item from the pipe and hands it on" {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Edited" 2>/dev/null | joy edit --priority high 2>/dev/null | joy close >/dev/null 2>&1
    ID=$(only_id)
    [ "$(joy show "$ID" --json | jq -r '.data.priority')" = "high" ]
    [ "$(status_of "$ID")" = "closed" ]
}

@test "a change that changes nothing still hands the item on" {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Twice" >/dev/null 2>&1
    ID=$(only_id)
    joy start "$ID" >/dev/null 2>&1
    joy start "$ID" 2>/dev/null | joy submit >/dev/null 2>&1
    [ "$(status_of "$ID")" = "review" ]
}

@test "a command that fails hands nothing on, and the next one misses its ID" {
    joy init --name "T" >/dev/null 2>&1
    run bash -c 'joy add nonsense "X" 2>/dev/null | joy start'
    [ "$status" -eq 2 ]
    [[ "$output" == *"required arguments were not provided"* ]]
    [[ "$output" == *"<ID>"* ]]
}

@test "without an ID and without a command in front the ID is missing, as before" {
    joy init --name "T" >/dev/null 2>&1
    run joy start < /dev/null
    [ "$status" -eq 2 ]
    [[ "$output" == *"required arguments were not provided"* ]]
}

@test "an ID that is written wins over what arrives" {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Written" >/dev/null 2>&1
    WRITTEN=$(only_id)
    joy add task "Arriving" 2>/dev/null | joy start "$WRITTEN" >/dev/null 2>&1
    [ "$(status_of "$WRITTEN")" = "in-progress" ]
}

@test "--json stays the answer in a pipe" {
    joy init --name "T" >/dev/null 2>&1
    run bash -c 'joy add task "Json" --json 2>/dev/null | jq -r ".data.title"'
    [ "$output" = "Json" ]
}

@test "at a terminal a command says what it always said, and no bare ID" {
    joy init --name "T" >/dev/null 2>&1
    # not under `run`: on Windows pty_run skips the case
    pty_run "joy add task Typed" > "$TEST_DIR/said" 2>&1 || true
    output=$(cat "$TEST_DIR/said")
    ID=$(only_id)
    [[ "$output" == *"Created $ID Typed"* ]]
    [ "$(echo "$output" | grep -c "$ID")" -eq 1 ]
}
