#!/usr/bin/env bats
# Every item has `from` (earliest start) and `until` (end), a calendar
# date or an instant; the job's window is gone (JOY-02E9-C5). A job file
# from before, with its window, reads as `from` and `until`. Saying either
# lifts the project's format to 6 in the same write. Nothing is derived:
# an item without `until` takes nothing from its milestone or its parent.
# A job's priority and effort are the item's, as on any item.

load setup

make_job() {
    joy add task "Scoped work"
    SCOPE_ID=$(joy ls 2>/dev/null | grep "Scoped work" | awk '{print $1}')
    joy add job "Deliver scoped work" "$SCOPE_ID" "$@"
    JOB_ID=$(joy ls -J 2>/dev/null | grep "Deliver scoped work" | awk '{print $1}')
    JOB_FILE=$(find .joy/jobs -name "$JOB_ID-*.yaml")
}

item_id() {
    joy ls 2>/dev/null | grep "$1" | awk '{print $1}'
}

@test "joy add and joy edit take --from and --until on a task" {
    setup_human_auth
    joy add task "Dated" --from 2026-12-01 --until 2026-12-24T18:00:00Z
    ID=$(item_id Dated)
    FILE=$(find .joy/items -name "$ID-*.yaml")
    grep -q "^from: 2026-12-01" "$FILE"
    grep -q "^until: 2026-12-24T18:00:00Z" "$FILE"
    run joy show "$ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"From:"*"2026-12-01"* ]]
    [[ "$output" == *"Until:"*"2026-12-24"* ]]
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.from == "2026-12-01" and (.data.until | startswith("2026-12-24"))' >/dev/null
    joy edit "$ID" --until 2027-01-31
    grep -q "^until: 2027-01-31" "$FILE"
    joy edit "$ID" --from none --until none
    ! grep -q "^from:" "$FILE"
    ! grep -q "^until:" "$FILE"
}

@test "a date that cannot be read is refused on add and edit" {
    setup_human_auth
    run joy add task "Bad" --until soon
    [ "$status" -ne 0 ]
    [[ "$output" == *"invalid --until"* && "$output" == *"yesterday"* ]]
    joy add task "Fine"
    run joy edit "$(item_id Fine)" --from 31.13.2026
    [ "$status" -ne 0 ]
    [[ "$output" == *"invalid --from"* ]]
}

@test "the old job options are gone" {
    setup_human_auth
    make_job
    run joy edit "$JOB_ID" --not-before 2026-12-01
    [ "$status" -ne 0 ]
}

@test "the first item that says a date lifts the format to 6, no other does" {
    setup_human_auth
    joy add task "Plain"
    [ "$(head -1 .joy/project.yaml)" = "format: 4" ]
    joy add task "Dated" --until 2026-12-24
    [ "$(head -1 .joy/project.yaml)" = "format: 6" ]
    joy project set name "Renamed"
    [ "$(head -1 .joy/project.yaml)" = "format: 6" ]
}

@test "a job reads its item's until, and a job file with a window reads as from and until" {
    setup_human_auth
    make_job
    # as a joy before wrote it: the window with not_before and deadline
    sed -i 's/^job:$/job:\n  window:\n    not_before: 2026-12-01T00:00:00Z\n    deadline: 2026-12-24T00:00:00Z/' "$JOB_FILE"
    grep -q "deadline: 2026-12-24" "$JOB_FILE"
    run joy show "$JOB_ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"From:"*"2026-12-01"* ]]
    [[ "$output" == *"Until:"*"2026-12-24"* ]]
    # written again, the file says from and until at the top
    joy edit "$JOB_ID" --max-tokens 5
    grep -q "^from: 2026-12-01" "$JOB_FILE"
    grep -q "^until: 2026-12-24" "$JOB_FILE"
    ! grep -q "window:\|not_before\|deadline" "$JOB_FILE"
    [ "$(head -1 .joy/project.yaml)" = "format: 6" ]
}

@test "a job's priority and effort are set and changed like on any item" {
    setup_human_auth
    make_job --priority high --effort 3
    run joy show "$JOB_ID" --json
    echo "$output" | jq -e '.data.priority == "high" and .data.effort == 3' >/dev/null
    joy edit "$JOB_ID" --priority low --effort 1
    run joy show "$JOB_ID" --json
    echo "$output" | jq -e '.data.priority == "low" and .data.effort == 1' >/dev/null
}

@test "joy ls -c shows from and until as columns" {
    setup_human_auth
    joy add task "Dated" --from 2026-12-01 --until 2026-12-24
    joy add task "Undated"
    run joy ls -c from,until
    [ "$status" -eq 0 ]
    [[ "$output" == *"FROM"*"UNTIL"* ]]
    [[ "$output" == *"Dated"* ]]
    echo "$output" | grep Dated | grep -q "2026-12-01"
    echo "$output" | grep Dated | grep -q "2026-12-24"
    echo "$output" | grep Undated | grep -q "\-  *\-  *Undated"
}

@test "nothing is derived: no date from the milestone or the parent" {
    setup_human_auth
    joy milestone add "Release" --date 2026-12-31 >/dev/null
    MS=$(joy milestone ls --json | jq -r '.data.milestones[0].id')
    joy add epic "Parent" --until 2026-12-24 --milestone "$MS"
    PARENT=$(item_id Parent)
    joy add task "Child" --parent "$PARENT" --milestone "$MS"
    CHILD=$(item_id Child)
    run joy show "$CHILD"
    [[ "$output" != *"Until:"* && "$output" != *"From:"* ]]
    run joy show "$CHILD" --json
    echo "$output" | jq -e '.data | (has("until") | not) and (has("from") | not)' >/dev/null
    run joy ls -c until
    echo "$output" | grep Child | grep -q "\-  *Child"
}

@test "--from and --until are spans on ls and on a board, and can be pinned" {
    setup_human_auth
    joy add task "Soon" --from 2026-12-01 --until 2026-12-24
    joy add task "Later" --until 2027-03-01
    joy add task "Undated"
    run joy ls --until 2026-12-01..2026-12-31
    [[ "$output" == *"Soon"* && "$output" != *"Later"* && "$output" != *"Undated"* ]]
    run joy ls --from 2026-12-01..
    [[ "$output" == *"Soon"* && "$output" != *"Later"* ]]
    run joy ls --until nonsense
    [ "$status" -ne 0 ]
    [[ "$output" == *"FROM..TO"* ]]
    joy board add "Ends" --group priority --until ..2026-12-31
    ID=$(joy board ls --json | jq -r '.data.boards[] | select(.name == "Ends") | .id')
    grep -q "until: ..2026-12-31" .joy/config/boards/*.yaml
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
    run joy board edit "$ID" --unpin --until ..2026-12-31 --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data | has("filter") | not' >/dev/null
    run joy board show "$ID" --from 2026-12-01.. --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "--from and --until take words, and the file keeps the date they resolved to" {
    setup_human_auth
    TOMORROW=$(date -d tomorrow +%Y-%m-%d)
    YESTERDAY=$(date -d yesterday +%Y-%m-%d)
    IN_A_WEEK=$(date -d "+7 days" +%Y-%m-%d)
    AGO=$(date -d "-3 days" +%Y-%m-%d)
    joy add task "Words" --from yesterday --until tomorrow
    ID=$(item_id Words)
    FILE=$(find .joy/items -name "$ID-*.yaml")
    grep -q "^from: $YESTERDAY" "$FILE"
    grep -q "^until: $TOMORROW" "$FILE"
    ! grep -q "tomorrow\|yesterday" "$FILE"
    joy edit "$ID" --until +1w --from=-3d
    grep -q "^until: $IN_A_WEEK" "$FILE"
    grep -q "^from: $AGO" "$FILE"
    joy edit "$ID" --until 2026-12-24
    grep -q "^until: 2026-12-24" "$FILE"
}

@test "the ends of a span take words, and a pinned word stays a word" {
    setup_human_auth
    TOMORROW=$(date -d tomorrow +%Y-%m-%d)
    joy add task "Soon" --until "$TOMORROW"
    joy add task "Far" --until 2031-01-01
    run joy ls --until today..+1w
    [[ "$output" == *"Soon"* && "$output" != *"Far"* ]]
    run joy ls --until yesterday..
    [[ "$output" == *"Soon"* && "$output" == *"Far"* ]]
    run joy ls --created yesterday..
    [[ "$output" == *"Soon"* ]]
    run joy ls --until soon..
    [ "$status" -ne 0 ]
    [[ "$output" == *"yesterday, fri, +3d"* && "$output" == *"duration"* ]]
    # alone, a word is neither form
    run joy ls --until tomorrow
    [ "$status" -ne 0 ]
    joy board add "Week" --group priority --until ..+1w
    grep -q "until: ..+1w" .joy/config/boards/*.yaml
    ID=$(joy board ls --json | jq -r '.data.boards[] | select(.name == "Week") | .id')
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}
