#!/usr/bin/env bats
# The decisions: the decisions board grouped by validity instead of
# status, and the val column of joy ls (JOY-01B5-21, JOY-02E7-1A). -D and
# --decisions left joy ls; the decisions are joy board show decisions.

load setup

@test "joy ls takes no -D: the decisions are a board, and ls -T decision -c val lists them" {
    setup_human_auth
    joy add decision "A weighty decision"
    joy add task "An unrelated task"
    run joy ls -D
    [ "$status" -ne 0 ]
    run joy ls --decisions
    [ "$status" -ne 0 ]
    run joy ls -T decision -c val
    [ "$status" -eq 0 ]
    [[ "$output" == *"VAL"* ]]
    [[ "$output" == *"A weighty decision"* ]]
    [[ "$output" != *"An unrelated task"* ]]
    run joy board show decisions --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].items[].title] == ["A weighty decision"]' >/dev/null
}

@test "joy board show decisions groups decisions by validity" {
    setup_human_auth
    joy add decision "Accepted rule"
    ID=$(joy ls -T decision 2>/dev/null | grep "Accepted rule" | awk '{print $1}')
    joy close "$ID"
    run joy board show decisions --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups[] | select(.value == "accepted") | .count == 1' >/dev/null
}

@test "joy ls -c val shows the validity column" {
    setup_human_auth
    joy add decision "Column via key"
    run joy ls -c val
    [ "$status" -eq 0 ]
    [[ "$output" == *"VAL"* ]]
}

@test "a decision without validity stands in the proposed group" {
    setup_human_auth
    joy add decision "Board without validity"
    run joy board show decisions --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups[0].value == "proposed"' >/dev/null
    echo "$output" | jq -e '[.data.groups[].value] | index(null) == null' >/dev/null
    echo "$output" | jq -e '.data.groups[] | select(.value == "proposed") | .items[0].title == "Board without validity"' >/dev/null
}

@test "joy ls -c val shows a decision without validity as proposed" {
    setup_human_auth
    joy add decision "Still open"
    run joy ls -c val
    [ "$status" -eq 0 ]
    [[ "$output" == *"pro"* ]]
}

@test "joy -D and joy board -D are gone" {
    setup_human_auth
    run joy -D
    [ "$status" -ne 0 ]
    run joy board -D
    [ "$status" -ne 0 ]
}

@test "joy board show ideas groups ideas by status and joy ideas does not exist" {
    setup_human_auth
    joy add idea "A thought"
    joy add task "Not an idea"
    run joy board show ideas --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
    run joy ideas
    [ "$status" -ne 0 ]
}

# A decision's status and validity are one workflow (the rule lives in
# joy-core): each change brings the other along and says both.

@test "a decision closed while proposed is accepted, and both changes are said" {
    setup_human_auth
    joy add decision "Rule A"
    ID=$(joy ls -T decision 2>/dev/null | grep "Rule A" | awk '{print $1}')
    run joy close "$ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"->"*"closed"* ]]
    [[ "$output" == *"proposed"*"->"*"accepted"* ]]
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.validity == "accepted" and .data.status == "closed"' >/dev/null
}

@test "reopening a closed decision makes it proposed again" {
    setup_human_auth
    joy add decision "Rule B"
    ID=$(joy ls -T decision 2>/dev/null | grep "Rule B" | awk '{print $1}')
    joy close "$ID"
    run joy status "$ID" open
    [ "$status" -eq 0 ]
    [[ "$output" == *"accepted"*"->"*"proposed"* ]]
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.validity == "proposed" and .data.status == "open"' >/dev/null
}

@test "joy edit --validity rejected closes the decision, --validity proposed makes it new" {
    setup_human_auth
    joy add decision "Rule C"
    ID=$(joy ls -T decision 2>/dev/null | grep "Rule C" | awk '{print $1}')
    run joy edit "$ID" --validity rejected
    [ "$status" -eq 0 ]
    [[ "$output" == *"Updated"* ]]
    [[ "$output" == *"->"*"closed"* ]]
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.validity == "rejected" and .data.status == "closed"' >/dev/null
    joy edit "$ID" --validity proposed
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.validity == "proposed" and .data.status == "new"' >/dev/null
}

@test "a decision that is not closed is proposed, and proposed leaves its status where it is" {
    setup_human_auth
    joy add decision "Rule D"
    ID=$(joy ls -T decision 2>/dev/null | grep "Rule D" | awk '{print $1}')
    joy status "$ID" in-progress
    run joy edit "$ID" --validity proposed
    [ "$status" -eq 0 ]
    run joy show "$ID" --json
    echo "$output" | jq -e '.data.status == "in-progress"' >/dev/null
    run joy board show decisions --json
    echo "$output" | jq -e '.data.groups[] | select(.value == "proposed") | .items[0].title == "Rule D"' >/dev/null
}

@test "a task is no decision: closing it sets no validity" {
    setup_human_auth
    joy add task "A task"
    TID=$(joy ls 2>/dev/null | grep "A task" | awk '{print $1}')
    joy close "$TID"
    run joy show "$TID" --json
    echo "$output" | jq -e '.data.validity == null' >/dev/null
}
