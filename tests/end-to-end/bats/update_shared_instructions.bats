#!/usr/bin/env bats
# `joy update` brings a project of the former layout (a file of its own for
# every AI tool) to the shared AGENTS.md, also where the version marker already
# says this joy.

load setup

block() {
    printf '<!-- joy:start -->\nformer instructions\n<!-- joy:end -->'
}

former_layout() {
    setup_human_auth
    joy project member add qwen --passphrase "$TEST_PASSPHRASE"
    joy project member add copilot --passphrase "$TEST_PASSPHRASE"
    for dir in .qwen .github; do
        mkdir -p "$dir/skills/joy"
        echo former > "$dir/skills/joy/SKILL.md"
        echo former > "$dir/skills/joy/setup.md"
    done
    block > .qwen/QWEN.md
    { printf '# Ours\n\n'; block; } > .github/copilot-instructions.md
    awk '/^\.claude\/$/{print; print "AGENTS.md"; print ".github/copilot-instructions.md"; next} {print}' \
        .gitignore > .gitignore.tmp && mv .gitignore.tmp .gitignore
    git add -A
    git add -f .github/copilot-instructions.md
    git -c core.hooksPath=/dev/null commit -q -m "seed [no-item]"
}

@test "joy update moves the former layout and names it before" {
    former_layout
    run joy update --check
    [ "$status" -eq 2 ]
    [[ "$output" == *"moves to AGENTS.md: .qwen/QWEN.md, .qwen/skills/joy"* ]]
    [[ "$output" == *".gitignore block"*"out of date"* ]]
    [ -f .qwen/QWEN.md ]

    joy update --no-binary --force </dev/null
    grep -q 'data.session_env' AGENTS.md
    [ -f .agents/skills/joy/SKILL.md ]
    [ ! -e .qwen/QWEN.md ]
    [ ! -e .qwen/skills ]
    [ ! -e .github/skills ]
    [ "$(cat .github/copilot-instructions.md)" = "# Ours" ]
    git ls-files --error-unmatch .github/copilot-instructions.md
    ! git ls-files --error-unmatch AGENTS.md
    [ -z "$(git status --porcelain)" ] || { git status --porcelain; return 1; }

    run joy update --check
    [ "$status" -eq 0 ]
    run joy update --no-binary --force
    [[ "$output" == *"nothing to refresh"* ]]
    [ -z "$(git status --porcelain)" ]
}

@test "the first command of a newer joy moves the layout in one commit" {
    former_layout
    git config joy.last-sync-version 0.1.0
    joy ls
    grep -q 'data.session_env' AGENTS.md
    [ ! -e .qwen/QWEN.md ]
    ! grep -q '^AGENTS\.md' .gitignore
    [ -z "$(git status --porcelain)" ] || { git status --porcelain; return 1; }
}

@test "a person's own AGENTS.md is shown by git and never committed by the update" {
    former_layout
    { printf '# Ours\n\n'; block; } > AGENTS.md
    joy update --no-binary --force </dev/null
    [ "$(head -1 AGENTS.md)" = "# Ours" ]
    [[ "$(git status --porcelain)" == "?? AGENTS.md" ]] || { git status --porcelain; return 1; }
}
