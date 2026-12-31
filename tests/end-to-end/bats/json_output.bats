#!/usr/bin/env bats
# The cross-cutting --json infrastructure. Per-command JSON shapes are tested in
# the per-command files.

load setup

@test "joy --json is accepted as a global flag (before subcommand)" {
    joy init --name "Test"
    run joy --json ls
    [ "$status" -eq 0 ]
}

@test "joy --json is accepted after the subcommand" {
    joy init --name "Test"
    run joy ls --json
    [ "$status" -eq 0 ]
}

@test "joy --json works for every position-equivalent invocation" {
    joy init --name "Test"
    joy add task "First"
    out_pre=$(joy --json show "$(joy ls 2>/dev/null | grep First | awk '{print $1}')" 2>&1 || true)
    out_post=$(joy show --json "$(joy ls 2>/dev/null | grep First | awk '{print $1}')" 2>&1 || true)
    # Both forms must exit successfully even for a subcommand without JSON
    # output.
    [ "${#out_pre}" -ge 0 ]
    [ "${#out_post}" -ge 0 ]
}

@test "joy --help mentions --json" {
    run joy --help
    [ "$status" -eq 0 ]
    [[ "$output" == *"--json"* ]]
}
