#!/usr/bin/env bats
# Every item has `from` (earliest start) and `until` (end), a day (no
# time) or a moment; the job's window is gone (JOY-02E9-C5). A job file
# from before, with its window, reads as `from` and `until`. Saying either
# lifts the project's format to 6 in the same write. Nothing is derived:
# an item without `until` takes nothing from its milestone or its parent.
# A job's priority and effort are the item's, as on any item.

load setup

make_job() {
    joy add task "Scoped work"
    SCOPE_ID=$(joy ls 2>/dev/null | grep "Scoped work" | awk '{print $1}')
    joy add job "Deliver scoped work" "$SCOPE_ID" "$@"
    JOB_ID=$(job_id "Deliver scoped work")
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
    # a day typed is stored as the day, no time
    grep -q "^from: 2026-12-01$" "$FILE"
    grep -q "^until: 2026-12-24T18:00:00Z" "$FILE"
    run joy show "$ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"From:"*"2026-12-01"* ]]
    [[ "$output" == *"Until:"*"2026-12-24 18:00"* ]]
    # JSON: a day as the day, a moment as the stored instant
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.from == "2026-12-01" and .data.until == "2026-12-24T18:00:00Z"' >/dev/null
    # a day typed as until is stored and shown as the day
    joy edit "$ID" --until 2027-01-31
    grep -q "^until: 2027-01-31$" "$FILE"
    ! grep -q "23:59" "$FILE"
    run joy show "$ID"
    SPAN=$(span_lines)
    [[ "$SPAN" == *"Until:"*"2027-01-31"* && "$SPAN" != *"2027-01-31 "* ]]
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

# The number itself is joy-core's (store.rs) and tested there; here it only
# has to rise and stay, whatever the next format is.
format_number() { sed -n '1s/^format: \([0-9][0-9]*\)$/\1/p' .joy/project.yaml; }

@test "the first item lifts the format, so an older joy names the update it needs" {
    setup_human_auth
    local new lifted
    new=$(format_number)
    joy add task "Plain"
    ! grep -q "^updated" .joy/items/*.yaml
    lifted=$(format_number)
    [ "$lifted" -gt "$new" ]
    joy add task "Dated" --until 2026-12-24
    [ "$(format_number)" -ge "$lifted" ]
    joy project set name "Renamed"
    [ "$(format_number)" -ge "$lifted" ]
}

@test "a job reads its item's until, and a job file with a window reads as from and until" {
    setup_human_auth
    make_job
    # as a joy before wrote it: the window with not_before and deadline
    lines_after "job:" $'  window:\n    not_before: 2026-12-01T00:00:00Z\n    deadline: 2026-12-24T00:00:00Z' "$JOB_FILE"
    grep -q "deadline: 2026-12-24" "$JOB_FILE"
    run joy show "$JOB_ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"From:"*"2026-12-01"* ]]
    [[ "$output" == *"Until:"*"2026-12-24"* ]]
    # written again, the file says from and until at the top
    joy edit "$JOB_ID" --max-tokens 5
    grep -q "^from: 2026-12-01" "$JOB_FILE"
    grep -q "^until: 2026-12-24" "$JOB_FILE"
    ! grep -qE "window:|not_before|deadline" "$JOB_FILE"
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
    ID=$(joy board ls --json | jq -r '.data.boards[] | select(.title == "Ends") | .id')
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
    TOMORROW=$(day_from_today 1)
    YESTERDAY=$(day_from_today -1)
    IN_A_WEEK=$(day_from_today 7)
    AGO=$(day_from_today -3)
    joy add task "Words" --from yesterday --until tomorrow
    ID=$(item_id Words)
    FILE=$(find .joy/items -name "$ID-*.yaml")
    grep -q "^from: $YESTERDAY" "$FILE"
    grep -q "^until: $TOMORROW" "$FILE"
    ! grep -qE "tomorrow|yesterday" "$FILE"
    joy edit "$ID" --until +1w --from=-3d
    grep -q "^until: $IN_A_WEEK" "$FILE"
    grep -q "^from: $AGO" "$FILE"
    joy edit "$ID" --until 2026-12-24
    grep -q "^until: 2026-12-24$" "$FILE"
}

@test "the ends of a span take words, and a pinned word stays a word" {
    setup_human_auth
    TOMORROW=$(day_from_today 1)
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
    ID=$(joy board ls --json | jq -r '.data.boards[] | select(.title == "Week") | .id')
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

# The From and Until lines of a `joy show` output: what these checks read,
# so the item's own Created and Updated stamps (today's date) never count.
span_lines() {
    echo "$output" | grep -E '^(From|Until):'
}

@test "a day stays a day in any zone, a moment is local time stored in UTC" {
    setup_human_auth
    TZ=JST-9 joy add task "East" --from 2026-12-01 --until 2026-12-01
    FILE=$(find .joy/items -name "*east.yaml")
    grep -q "^from: 2026-12-01$" "$FILE"
    grep -q "^until: 2026-12-01$" "$FILE"
    ! grep -q "T[0-9][0-9]:" "$FILE"
    # shown as the day, whatever the zone
    for zone in JST-9 PST8 UTC; do
        TZ=$zone run joy show "$(item_id East)"
        [[ "$output" == *"From:"*"2026-12-01"* && "$output" == *"Until:"*"2026-12-01"* ]]
        SPAN=$(span_lines)
        [[ "$SPAN" != *"2026-12-01 "* && "$SPAN" != *"23:59"* ]]
    done
    TZ=PST8 run joy show "$(item_id East)" --json
    echo "$output" | jq -e '.data.until == "2026-12-01"' >/dev/null
    on_windows && skip "Windows keeps the zone in its settings, TZ does not change it"
    # a moment: 10:30 local, nine hours east, is 01:30 UTC; seen from the west it is the day before
    TZ=JST-9 joy add task "Moment" --until "2026-12-01 10:30"
    FILE=$(find .joy/items -name "*moment.yaml")
    grep -q "^until: 2026-12-01T01:30:00Z" "$FILE"
    TZ=PST8 run joy show "$(item_id Moment)"
    [[ "$output" == *"Until:"*"2026-11-30 17:30"* ]]
    TZ=PST8 run joy show "$(item_id Moment)" --json
    echo "$output" | jq -e '.data.until == "2026-12-01T01:30:00Z"' >/dev/null
}

@test "an input with a time is that local time, stored in UTC" {
    on_windows && skip "Windows keeps the zone in its settings, TZ does not change it"
    setup_human_auth
    TZ=JST-9 joy add task "Timed" --until "2026-12-01 10:30"
    FILE=$(find .joy/items -name "*timed.yaml")
    grep -q "^until: 2026-12-01T01:30:00Z" "$FILE"
    TZ=JST-9 run joy show "$(item_id Timed)"
    [[ "$output" == *"Until:"*"2026-12-01 10:30"* ]]
}

@test "a day counts as the whole local day when compared, and is never rewritten" {
    setup_human_auth
    joy add task "Day"
    ID=$(item_id "Day")
    FILE=$(find .joy/items -name "$ID-*.yaml")
    lines_before "created:" "until: 2026-12-01" "$FILE"
    TZ=PST8 run joy show "$ID"
    SPAN=$(span_lines)
    [[ "$SPAN" == *"Until:"*"2026-12-01"* && "$SPAN" != *"2026-12-01 "* ]]
    # it ends on 1 December local: inside the span in the west and east
    TZ=PST8 run joy ls --until 2026-12-01..2026-12-01
    [[ "$output" == *"Day"* ]]
    TZ=JST-9 run joy ls --until 2026-12-01..2026-12-01
    [[ "$output" == *"Day"* ]]
    TZ=JST-9 run joy ls --until 2026-12-02..2026-12-05
    [[ "$output" != *"Day"* ]]
    grep -q "^until: 2026-12-01$" "$FILE"
}

@test "spans are read on the local day" {
    on_windows && skip "Windows keeps the zone in its settings, TZ does not change it"
    setup_human_auth
    # created now: its local day in each zone is the one the zone says
    joy add task "Now"
    for zone in JST-9 PST8 UTC; do
        DAY=$(TZ=$zone date +%Y-%m-%d)
        TZ=$zone run joy ls --created "$DAY..$DAY"
        [[ "$output" == *"Now"* ]]
        TZ=$zone run joy ls --created 0d
        [[ "$output" == *"Now"* ]]
    done
}

@test "+3d and -3d are points everywhere, a duration alone only counts back in --created and --updated" {
    setup_human_auth
    IN_3_DAYS=$(day_from_today 3)
    joy add task "Points" --until +3d
    FILE=$(find .joy/items -name "$(item_id Points)-*.yaml")
    grep -q "^until: $IN_3_DAYS" "$FILE"
    # without its sign a number of days is no point
    run joy add task "Bare" --until 3d
    [ "$status" -ne 0 ]
    run joy ls --until=-3d..+1w
    [[ "$output" == *"Points"* ]]
    run joy ls --until 3d..
    [ "$status" -ne 0 ]
    # a filter on the item's own days takes a span, never a duration alone
    run joy ls --until 3d
    [ "$status" -ne 0 ]
    [[ "$output" == *"--until takes a span FROM..TO"* && "$output" == *"--created and --updated only"* ]]
    run joy board show kanban --from 2w
    [ "$status" -ne 0 ]
    [[ "$output" == *"--from takes a span FROM..TO"* ]]
    run joy ls --created 3d
    [[ "$output" == *"Points"* ]]
}
