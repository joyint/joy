#!/usr/bin/env bats
# The -D / --decisions view: filter to decisions, show the val column,
# and the decisions board grouped by validity instead of status
# (JOY-01B5-21, JOY-02E7-1A).

load setup

@test "joy ls -D filters to decisions and shows the VAL column" {
    setup_human_auth
    joy add decision "A weighty decision"
    joy add task "An unrelated task"
    run joy ls -D
    [ "$status" -eq 0 ]
    [[ "$output" == *"VAL"* ]]
    [[ "$output" == *"A weighty decision"* ]]
    [[ "$output" != *"An unrelated task"* ]]
}

@test "joy ls -D is the long form --decisions too" {
    setup_human_auth
    joy add decision "Long form decision"
    run joy ls --decisions
    [ "$status" -eq 0 ]
    [[ "$output" == *"Long form decision"* ]]
}

@test "joy board show decisions groups decisions by validity" {
    setup_human_auth
    joy add decision "Accepted rule"
    ID=$(joy ls -D 2>/dev/null | grep "Accepted rule" | awk '{print $1}')
    joy close "$ID"
    run joy board show decisions --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups[] | select(.value == "accepted") | .count == 1' >/dev/null
}

@test "joy ls -c val shows the validity column without -D" {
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
