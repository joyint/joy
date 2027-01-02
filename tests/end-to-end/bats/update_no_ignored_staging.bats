#!/usr/bin/env bats
# joy ai init and joy update never stage paths listed in the joy-managed
# .gitignore block.

load setup

# Lists every path matching one of the AI-tool gitignore globs. Mirrors the
# joy-managed gitignore block; extend it with new AI-tool patterns.
_ai_tool_staged() {
    git diff --name-only --cached | grep -E '^(\.claude/|\.qwen/|\.vibe/|\.agents/(skills/joy/|agents/joy-)|\.github/copilot|\.github/copilot-instructions\.md|\.github/prompts/|\.github/agents/|AGENTS\.md)' || true
}

@test "joy ai init does not stage gitignored AI-tool files" {
    setup_human_auth
    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null >/dev/null 2>&1

    local leaked
    leaked=$(_ai_tool_staged)
    [ -z "$leaked" ] || {
        echo "AI-tool files were staged despite being gitignored:"
        printf '  %s\n' $leaked
        return 1
    }
}

@test "joy update refreshes a stale AI-tool file without warnings or staging" {
    setup_human_auth
    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null >/dev/null 2>&1

    # Overwrite a rendered AI-tool file with content that does not match the
    # template. SKILL.md is used because joy ai init writes one for every
    # configured tool.
    local skill_path
    skill_path=$(find .claude/skills .agents/skills -name SKILL.md 2>/dev/null | head -1)
    [ -n "$skill_path" ] || skip "no AI tool with SKILL.md was configured"
    echo "STALE-MARKER-$(date +%s%N)" > "$skill_path"

    # `joy update --check` exits non-zero when stale; asserting it keeps the
    # test from passing on a no-op run.
    run joy update --check
    [ "$status" -ne 0 ]
    [[ "$output" == *"outdated"* ]] || [[ "$output" == *"Stale items"* ]]

    run joy update
    [ "$status" -eq 0 ]
    ! grep -q "^STALE-MARKER-" "$skill_path"
    [[ "$output" != *"auto-git add failed"* ]]
    [[ "$output" != *"paths are ignored"* ]]
    local leaked
    leaked=$(_ai_tool_staged)
    [ -z "$leaked" ] || {
        echo "joy update staged ignored AI-tool files:"
        printf '  %s\n' $leaked
        return 1
    }
}

@test "joy update does not stage gitignored AI-tool files" {
    setup_human_auth
    joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null >/dev/null 2>&1

    local before
    before=$(git diff --name-only --cached | sort)

    # Append a newline to every rendered AI-tool file so joy update has to
    # rewrite it.
    find .claude .vibe .agents .github -type f 2>/dev/null \
        | while read -r f; do echo "" >> "$f"; done
    [ -f AGENTS.md ] && echo "" >> AGENTS.md

    run joy update
    [ "$status" -eq 0 ]
    [[ "$output" != *"auto-git add failed"* ]]
    [[ "$output" != *"paths are ignored"* ]]

    local leaked
    leaked=$(_ai_tool_staged)
    [ -z "$leaked" ] || {
        echo "joy update staged ignored AI-tool files:"
        printf '  %s\n' $leaked
        return 1
    }

    local after
    after=$(git diff --name-only --cached | sort)
    [ "$before" = "$after" ] || {
        echo "joy update changed the staged set:"
        diff <(echo "$before") <(echo "$after") || true
        return 1
    }
}
