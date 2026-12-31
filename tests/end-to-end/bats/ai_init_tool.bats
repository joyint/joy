#!/usr/bin/env bats
# joy ai init --tool sets up exactly one tool.

load setup

@test "ai init --tool claude registers only claude" {
    joy init --name "Tool Test" 2>/dev/null
    joy auth init --passphrase "correct horse battery staple" >/dev/null
    run joy ai init --tool claude --passphrase "correct horse battery staple"
    [ "$status" -eq 0 ]
    members_grep -q "claude"
    ! members_grep -q "qwen"
    [ -f .claude/CLAUDE.md ]
    [ ! -d .qwen ]

    run joy ai reset --tool claude --force
    [ "$status" -eq 0 ]
    [ ! -f .claude/CLAUDE.md ]

    run joy ai init --tool nope --passphrase "correct horse battery staple"
    [ "$status" -ne 0 ]
    [[ "$output" == *"known tools"* ]]
}
