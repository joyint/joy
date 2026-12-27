#!/usr/bin/env bats
# A release is the items closed since the last one. Without any, `joy
# release record` makes none: no record, no commit, no tag, with or
# without --force.

load setup

@test "joy release record makes no release when nothing has been closed" {
    joy init --name "Test"
    joy add task "still open"
    git add -A && git commit -m "init [no-item]" --quiet
    before=$(git rev-parse HEAD)

    for force in "" --force; do
        run joy release record patch $force
        [ "$status" -eq 0 ]
        [[ "$output" == *"No items closed since last release."* ]]
        [ -z "$(git tag -l)" ]
        [ "$(git rev-parse HEAD)" = "$before" ]
        [ -z "$(ls .joy/releases 2>/dev/null)" ]
    done
}
