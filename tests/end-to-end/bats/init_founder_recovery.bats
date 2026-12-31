#!/usr/bin/env bats
# A Joy project must have a founding member (the root of the attestation chain).
# `joy project member add` attests with the CALLER's key, so a member-less
# project cannot bootstrap one. `joy init` must therefore (1) fail fast when no
# founding identity is available, and (2) self-heal an existing member-less
# project on the next `joy init`.

load setup

@test "joy init refuses by name when nobody can be asked, and leaves nothing behind" {
    # setup() configured a git identity; remove it to model a fresh repo whose
    # author never ran `git config`. HOME is isolated, so there is no global
    # identity either. bats gives joy no terminal: this is the background host,
    # which refuses instead of asking.
    git config --unset user.email
    git config --unset user.name || true

    run joy init --name "Late Identity"
    [ "$status" -ne 0 ]
    [[ "$output" == *"this project does not know who you are; run joy init --user <address>"* ]]
    [ ! -d .joy ]
}

@test "joy init under a live delegation session refuses by name" {
    # A REAL session: setup_ai_session mints one the way an agent gets it. bats
    # gives joy no terminal, so the terminal-beats-session part of the rule is
    # proven in joy-cli's founder_terminal.rs; this case shows the whole chain
    # (live session, fresh checkout, no git identity) refuses by name.
    setup_human_auth
    setup_ai_session testai

    mkdir -p "$TEST_DIR/delegated"
    cd "$TEST_DIR/delegated"
    git init --quiet

    run joy init --name "Delegated"
    [ "$status" -ne 0 ]
    [[ "$output" == *"this project does not know who you are; run joy init --user <address>"* ]]
    [ ! -d .joy ]
    cd "$TEST_DIR"
}

@test "joy init succeeds once a git identity is set (the documented recovery)" {
    git config --unset user.email
    git config --unset user.name || true
    run joy init --name "Late Identity"
    [ "$status" -ne 0 ]
    [ ! -d .joy ]

    git config user.email "test@example.com"
    git config user.name "Test User"
    run joy init --name "Late Identity"
    [ "$status" -eq 0 ]
    members_grep -q "test@example.com"
}

@test "joy init --user registers the founder without any git identity" {
    git config --unset user.email
    git config --unset user.name || true

    run joy init --name "By Flag" --user "founder@example.com"
    [ "$status" -eq 0 ]
    members_grep -q "founder@example.com"
}

@test "joy init self-heals a member-less project on re-init" {
    joy init --name "Healme" >/dev/null

    # Model a legacy member-less project by dropping the members mapping
    # (everything from `members:` up to the next top-level key `created:`).
    awk '/^members:/{skip=1} /^created:/{skip=0} !skip' .joy/project.yaml > .joy/project.yaml.tmp
    mv .joy/project.yaml.tmp .joy/project.yaml
    rm -rf .joy/members
    ! members_grep -q "test@example.com"

    run joy init
    [ "$status" -eq 0 ]
    [[ "$output" == *"founding member"* ]]
    members_grep -q "test@example.com"
}

@test "joy init warns when re-init cannot heal a member-less project" {
    joy init --name "Healme" >/dev/null
    awk '/^members:/{skip=1} /^created:/{skip=0} !skip' .joy/project.yaml > .joy/project.yaml.tmp
    mv .joy/project.yaml.tmp .joy/project.yaml
    rm -rf .joy/members

    # No identity available and none on disk: re-init sets up the local
    # environment but cannot register a founder, so it warns instead of healing.
    git config --unset user.email
    git config --unset user.name || true
    run joy init
    [ "$status" -eq 0 ]
    [[ "$output" == *"no founding member"* ]]
    ! members_grep -q "@example.com"
}

@test "joy init needs no git binary" {
    # A PATH that contains joy but not git. joy init reaches git through git2,
    # so a host without the binary, like the platform, can create a project:
    # founder, staged store and per-clone config.
    run env PATH="$(dirname "$JOY_BIN")" joy init --name "No Git" --acronym NG
    [ "$status" -eq 0 ]
    members_grep -q "@example.com"
    [ "$(git config --local core.hooksPath)" = ".joy/hooks" ]
    git config --local merge.joy-yaml.driver | grep -q "joy merge driver"
    git diff --cached --name-only | grep -qx ".joy/project.yaml"
}
