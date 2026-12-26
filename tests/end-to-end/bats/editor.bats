#!/usr/bin/env bats
# The editor joy opens: started without a shell on Windows, where
# Microsoft's terminal editor is the one taken when none is named
# (JOY-0315-CE), and never leaving a plaintext behind.

load setup

# PowerShell's machine: joy, the case's own programs and Windows itself, no
# Git Bash. The programs are .cmd files, since nothing here can run a script.
without_git_bash() {
    on_windows || skip "only Windows has no shell of its own"
    BIN_DIR="$TEST_DIR/bin"
    mkdir -p "$BIN_DIR"
    WITHOUT_SH="$(dirname "$JOY_BIN"):$BIN_DIR:$(cygpath "$SYSTEMROOT")/System32"
    unset EDITOR VISUAL
}

@test "on Windows joy comment opens edit without Git Bash" {
    without_git_bash
    setup_human_auth
    joy add task "Commented" >/dev/null
    ID=$(joy ls --json | jq -r '.data.items[0].id')
    printf '@(echo first line& echo second line)>%%1\r\n' > "$BIN_DIR/edit.cmd"
    PATH="$WITHOUT_SH" joy comment "$ID"
    run joy show "$ID"
    [[ "$output" == *"first line"* && "$output" == *"second line"* ]]
    run joy show "$ID" --json
    [[ "$output" != *'\r'* ]]
}

@test "on Windows the editor a member set starts with its flags, a .cmd too" {
    without_git_bash
    joy init --name "T" >/dev/null
    printf '@echo flag %%1>%%2\r\n' > "$BIN_DIR/code.cmd"
    joy config set editor "code -w" >/dev/null
    PATH="$WITHOUT_SH" joy project set description
    run joy project get description
    [ "$output" = "flag -w" ]
}

@test "joy crypt edit takes the editor a member set" {
    setup_human_auth
    mkdir -p secret
    echo "before" > secret/notes.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    printf '#!/bin/sh\necho after >> "$1"\n' > "$TEST_DIR/my-editor"
    make_program "$TEST_DIR/my-editor"
    joy config set editor "$TEST_DIR/my-editor" >/dev/null
    EDITOR=false joy crypt edit secret/notes.txt --passphrase "$TEST_PASSPHRASE"
    run joy crypt read secret/notes.txt --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"before"* && "$output" == *"after"* ]]
}

@test "joy crypt edit leaves no plaintext behind when the editor does not start" {
    setup_human_auth
    mkdir -p secret
    echo "the plaintext" > secret/notes.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    mkdir "$TEST_DIR/scratch"
    export TMPDIR="$TEST_DIR/scratch" TMP="$TEST_DIR/scratch" TEMP="$TEST_DIR/scratch"
    export EDITOR="$TEST_DIR/no-such-editor"
    run joy crypt edit secret/notes.txt --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"no-such-editor"* ]]
    [ -z "$(ls -A "$TEST_DIR/scratch")" ]
}
