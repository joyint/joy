#!/usr/bin/env bats
# JOY-0303-47: `joy release record` asks before it records a release with
# closed items; `--force` records without asking and still shows the release.

load setup

close_one_item() {
    joy init --name "T" >/dev/null
    git add -A && git commit -m "init [no-item]" --quiet
    id=$(joy add task "ship it" | grep -oiE '[A-Z]+-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{2}' | head -1)
    joy start "$id" >/dev/null
    joy submit "$id" >/dev/null
    joy approve "$id" >/dev/null 2>&1 || true
    joy close "$id" >/dev/null 2>&1 || true
}

@test "joy release record asks before it records, and records nothing on no" {
    close_one_item
    run bash -c "printf 'n\n' | joy release record patch"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Record release v0.0.1? [y/N]"* ]]
    [[ "$output" == *"Aborted."* ]]
    ! git tag -l | grep -q "^v0.0.1$"
}

@test "joy release record --force records without asking and shows the release" {
    close_one_item
    # </dev/null: a prompt would read EOF and abort instead of hanging.
    run bash -c "joy release record patch --force </dev/null"
    [ "$status" -eq 0 ]
    [[ "$output" == *"$id"* ]]
    [[ "$output" != *"Record release v0.0.1?"* ]]
    git tag -l | grep -q "^v0.0.1$"
}
