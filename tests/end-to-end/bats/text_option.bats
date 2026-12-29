#!/usr/bin/env bats
# A text option without its value opens the editor (JOY-031B-7C):
# `joy edit IT-0001 --description`. With its value the option is what it
# was. Without a terminal the missing value is the error it was.

load setup

# An editor that runs the given shell lines on the file it is handed ($1),
# and leaves a mark that it was started.
editor_doing() {
    {
        printf '#!/bin/sh\n'
        printf 'touch "%s/editor-started"\n' "$TEST_DIR"
        printf '%s\n' "$1"
    } > "$TEST_DIR/the-editor"
    make_program "$TEST_DIR/the-editor"
    export EDITOR="$TEST_DIR/the-editor"
    unset VISUAL
}

description_of() {
    joy show "$1" --json | jq -r '.data.description'
}

an_item() {
    joy init --name "T" >/dev/null 2>&1
    joy add task "Described" --description "first" >/dev/null 2>&1
    ID=$(joy ls --json | jq -r '.data.items[0].id')
}

@test "joy edit --description without its value opens the editor on the current text" {
    an_item
    editor_doing 'printf "\nsecond\n" >> "$1"'
    pty_run "joy edit $ID --description" >/dev/null
    [ "$(description_of "$ID")" = "first
second" ]
}

@test "joy add --description without its value takes what was written" {
    joy init --name "T" >/dev/null 2>&1
    editor_doing 'echo "written in the editor" > "$1"'
    pty_run "joy add task New --description" >/dev/null
    ID=$(joy ls --json | jq -r '.data.items[0].id')
    [ "$(description_of "$ID")" = "written in the editor" ]
}

@test "an empty save changes nothing" {
    an_item
    editor_doing ': > "$1"'
    # not under `run`: on Windows pty_run skips the case
    pty_run "joy edit $ID --description" > "$TEST_DIR/said" 2>&1 || true
    output=$(cat "$TEST_DIR/said")
    [[ "$output" == *"Empty description, nothing changed."* ]]
    [ -f "$TEST_DIR/editor-started" ]
    [ "$(description_of "$ID")" = "first" ]
}

@test "an empty save on joy add makes the item without a description" {
    joy init --name "T" >/dev/null 2>&1
    editor_doing ': > "$1"'
    pty_run "joy add task Bare --description" >/dev/null
    ID=$(joy ls --json | jq -r '.data.items[0].id')
    [ "$(description_of "$ID")" = "null" ]
}

@test "without a terminal the missing value is the error it was, and no editor starts" {
    an_item
    editor_doing 'echo "must not be taken" > "$1"'
    run joy edit "$ID" --description
    [ "$status" -eq 2 ]
    [[ "$output" == *"a value is required for '--description <DESCRIPTION>' but none was supplied"* ]]
    [ ! -f "$TEST_DIR/editor-started" ]
    [ "$(description_of "$ID")" = "first" ]
}

@test "with --json no editor starts either" {
    an_item
    editor_doing 'echo "must not be taken" > "$1"'
    # not under `run`: on Windows pty_run skips the case
    pty_run "joy edit $ID --description --json" > "$TEST_DIR/said" 2>&1 || true
    output=$(cat "$TEST_DIR/said")
    [[ "$output" == *"a value is required for '--description <DESCRIPTION>' but none was supplied"* ]]
    [ ! -f "$TEST_DIR/editor-started" ]
    [ "$(description_of "$ID")" = "first" ]
}

@test "with its value the option is what it was" {
    an_item
    editor_doing 'echo "must not be taken" > "$1"'
    joy edit "$ID" --description "given on the line" >/dev/null 2>&1
    [ "$(description_of "$ID")" = "given on the line" ]
    [ ! -f "$TEST_DIR/editor-started" ]
}

@test "an option behind --description is no value for it" {
    an_item
    editor_doing 'echo "from the editor" > "$1"'
    pty_run "joy edit $ID --description --priority high" >/dev/null
    [ "$(description_of "$ID")" = "from the editor" ]
    [ "$(joy show "$ID" --json | jq -r '.data.priority')" = "high" ]
}

@test "joy milestone add and edit open the editor for the description" {
    joy init --name "T" >/dev/null 2>&1
    editor_doing 'echo "the plan" > "$1"'
    pty_run "joy milestone add M1 --description" >/dev/null
    MS=$(joy milestone ls --json | jq -r '.data.milestones[0].id')
    run joy milestone show "$MS"
    [[ "$output" == *"the plan"* ]]
    editor_doing 'printf "\nand more\n" >> "$1"'
    pty_run "joy milestone edit $MS --description" >/dev/null
    run joy milestone show "$MS"
    [[ "$output" == *"the plan"* && "$output" == *"and more"* ]]
}

@test "joy project --description opens the editor on the current description" {
    joy init --name "T" >/dev/null 2>&1
    joy project --description "what it is" >/dev/null 2>&1
    editor_doing 'printf " and why" >> "$1"'
    pty_run "joy project --description" >/dev/null
    run joy project get description
    [ "$output" = "what it is and why" ]
}
