#!/usr/bin/env bats
# One Copilot CLI ships under two commands and `joy ai init` must detect either:
# `copilot` (npm) or `gh copilot`. A bare `gh` does not count: it is nearly
# everywhere and says nothing about Copilot.
#
# Tests drive AUTO-DETECTION (no `--tool`) on a PATH holding only the shims they
# ask for; the gh shim answers `copilot -- --version` only when Copilot sits
# behind it.

load setup

# PATH = the shims, the joy binary, and the system basics joy shells out to
# (`which`, git). Nothing else.
isolated_path() {
    BIN_DIR="$TEST_DIR/fake-bin"
    mkdir -p "$BIN_DIR"
    PATH="$BIN_DIR:$(dirname "$(command -v joy)"):/usr/bin:/bin"
    run which copilot
    [ "$status" -ne 0 ]
}

fake_copilot() {
    printf '#!/bin/sh\necho "GitHub Copilot CLI 1.0.85."\n' > "$BIN_DIR/copilot"
    make_program "$BIN_DIR/copilot"
}

# $1 = with-copilot: Copilot answers behind gh. Otherwise gh is there and
# Copilot is not.
fake_gh() {
    if [ "$1" = "with-copilot" ]; then
        cat > "$BIN_DIR/gh" <<'SH'
#!/bin/sh
[ "$1" = "copilot" ] && { echo "GitHub Copilot CLI 1.0.85."; exit 0; }
exit 1
SH
    else
        cat > "$BIN_DIR/gh" <<'SH'
#!/bin/sh
# what the real gh says without a terminal and without Copilot installed
[ "$1" = "copilot" ] && { echo "Copilot CLI not installed" >&2; exit 1; }
exit 1
SH
    fi
    make_program "$BIN_DIR/gh"
}

# </dev/null accepts every prompt's default. The editor signal is always stated,
# never inherited: an inherited TERM_PROGRAM from a VS Code terminal would make
# every "no Copilot here" test detect one.
init_and_detect() {
    TERM_PROGRAM="${EDITOR_SIGNAL:-none}" joy ai init --passphrase "$TEST_PASSPHRASE" </dev/null 2>/dev/null || true
}

@test "ai init detects Copilot under the plain copilot command" {
    setup_human_auth
    isolated_path
    fake_copilot

    init_and_detect

    [ -f .github/agents/implementer.agent.md ]
    members_grep -q "copilot"
}

@test "ai init detects Copilot under gh copilot alone" {
    setup_human_auth
    isolated_path
    fake_gh with-copilot
    [ ! -e "$BIN_DIR/copilot" ]

    init_and_detect

    [ -f .github/agents/implementer.agent.md ]
    members_grep -q "copilot"
}

@test "ai init detects Copilot when both commands are installed" {
    setup_human_auth
    isolated_path
    fake_copilot
    fake_gh with-copilot

    init_and_detect

    [ -f .github/agents/implementer.agent.md ]
    members_grep -q "copilot"
}

@test "a bare gh is not Copilot and registers no member" {
    setup_human_auth
    isolated_path
    fake_gh without-copilot

    init_and_detect

    [ ! -f .github/agents/implementer.agent.md ]
    ! members_grep -q "copilot"
}

# An editor of the VS Code family has Copilot Chat built in and reads the files
# this tool writes, so somebody who never installed a binary is still a Copilot
# user; `joy ai init` offers it there.
@test "ai init offers Copilot in a VS Code family terminal with no CLI at all" {
    setup_human_auth
    isolated_path
    [ ! -e "$BIN_DIR/copilot" ]
    [ ! -e "$BIN_DIR/gh" ]

    EDITOR_SIGNAL=vscode init_and_detect

    [ -f .github/agents/implementer.agent.md ]
    members_grep -q "copilot"
}

@test "no editor and no CLI means no Copilot" {
    setup_human_auth
    isolated_path

    EDITOR_SIGNAL=tmux init_and_detect

    [ ! -f .github/agents/implementer.agent.md ]
    ! members_grep -q "copilot"
}

# The probe must not be mistaken for consent: the real `gh` downloads the
# Copilot CLI unasked (about 166 MB) when it believes it runs in CI. Joy strips
# those variables first; this shim records it if any of them survives.
@test "the gh probe never runs in CI mode" {
    setup_human_auth
    isolated_path
    export PROBE_MARKER="$TEST_DIR/probe-ran-unattended"
    cat > "$BIN_DIR/gh" <<'SH'
#!/bin/sh
[ "$1" = "copilot" ] || exit 1
if [ -n "${CI:-}" ] || [ -n "${BUILD_NUMBER:-}" ] || [ -n "${RUN_ID:-}" ]; then
    # the real gh would start a silent download here
    echo "unattended" > "$PROBE_MARKER"
    exit 1
fi
echo "GitHub Copilot CLI 1.0.85."
SH
    make_program "$BIN_DIR/gh"

    export CI=1 BUILD_NUMBER=42 RUN_ID=7
    init_and_detect

    [ ! -f "$PROBE_MARKER" ]
    members_grep -q "copilot"
}

# Joy writes a skill, not the `/joy` prompt file, which worked only in VS Code's
# Local agent and which GitHub deprecated. A project set up by an older joy must
# be carried over, not left with both.
@test "an older copilot setup is migrated from the prompt file to the skill" {
    setup_human_auth
    isolated_path
    fake_copilot

    mkdir -p .github/prompts
    cat > .github/prompts/joy.prompt.md <<'OLD'
# Joy product management assistant
OLD
    init_and_detect

    [ -f .agents/skills/joy/SKILL.md ]
    [ -f .agents/skills/joy/setup.md ]
    [ ! -f .github/prompts/joy.prompt.md ]
    grep -q "^name: joy$" .agents/skills/joy/SKILL.md
    grep -q "/joy" AGENTS.md
}

@test "a fresh copilot setup writes the skill and no prompt file" {
    setup_human_auth
    isolated_path
    fake_copilot

    init_and_detect

    [ -f .agents/skills/joy/SKILL.md ]
    [ ! -e .github/prompts ]
    grep -q "^name: joy$" .agents/skills/joy/SKILL.md
}
