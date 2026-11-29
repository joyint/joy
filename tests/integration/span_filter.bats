#!/usr/bin/env bats
# --created and --updated: a filter on a time span, on ls and on boards,
# pinnable and unpinnable (JOY-02E9-74).

load setup

# Days are the person's local days; the zone is fixed here, not the machine's.
export TZ=UTC

board_id() {
    joy board ls --json | jq -r --arg n "$1" '.data.boards[] | select(.name == $n) | .id' | head -1
}

@test "ls --created takes a duration and dates, both days included" {
    setup_human_auth
    joy add task "Today's"
    TODAY=$(date -u +%Y-%m-%d)
    run joy ls --created 7d
    [ "$status" -eq 0 ]
    [[ "$output" == *"Today's"* ]]
    run joy ls --created "$TODAY..$TODAY"
    [[ "$output" == *"Today's"* ]]
    run joy ls --created "$TODAY.."
    [[ "$output" == *"Today's"* ]]
    run joy ls --created "..$TODAY"
    [[ "$output" == *"Today's"* ]]
    run joy ls --created "..2020-01-01"
    [[ "$output" != *"Today's"* ]]
    run joy ls --updated "2020-01-01..2020-12-31"
    [[ "$output" != *"Today's"* ]]
    run joy ls --updated 0d
    [[ "$output" == *"Today's"* ]]
}

@test "a span that cannot be read is refused with the two forms named" {
    setup_human_auth
    joy add task "Any"
    for bad in "yesterday" ".." "2026-13-40.." "2026-12-01..2026-01-01" "7"; do
        run joy ls --created "$bad"
        [ "$status" -ne 0 ]
        [[ "$output" == *"FROM..TO"* && "$output" == *"duration"* ]]
    done
    run joy board show kanban --updated nonsense
    [ "$status" -ne 0 ]
    [[ "$output" == *"FROM..TO"* ]]
}

@test "a board takes the span for the call and --pin stores it" {
    setup_human_auth
    joy add task "Fresh"
    joy board add "Spans" --group priority
    ID=$(board_id "Spans")
    run joy board show "$ID" --created ..2020-01-01 --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].count] | add == 0' >/dev/null
    ! grep -q "created" .joy/config/boards/*.yaml
    run bash -c "joy board show $ID --created 14d --pin --json 2>/dev/null"
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
    # Stored as the duration, not as dates.
    grep -q "^  created: 14d" .joy/config/boards/*.yaml
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "--unpin takes the span back" {
    setup_human_auth
    joy add task "Fresh"
    joy board add "Spans" --group priority --created ..2020-01-01 --updated 7d
    ID=$(board_id "Spans")
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 0' >/dev/null
    run joy board edit "$ID" --unpin --created 2021-01-01..
    [ "$status" -ne 0 ]
    [[ "$output" == *"is not pinned"* ]]
    run joy board edit "$ID" --unpin
    [[ "$output" == *"--created ..2020-01-01 --updated 7d"* ]]
    run joy board edit "$ID" --unpin --created ..2020-01-01 --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.filter.updated == "7d" and (.data.filter | has("created") | not)' >/dev/null
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "joy log --since still reads durations" {
    setup_human_auth
    run joy log --since 7d
    [ "$status" -eq 0 ]
    run joy log --since 7x
    [ "$status" -ne 0 ]
}
