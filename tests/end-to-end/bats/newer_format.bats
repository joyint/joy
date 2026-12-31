#!/usr/bin/env bats
# A project written by a newer joy is named in one sentence, with what to do,
# before anything of it is read.

load setup

@test "a project from a newer joy says one sentence: update joy" {
    setup_human_auth
    joy add task "Readable today" >/dev/null
    sed_inplace "s/^format: [0-9]*$/format: 99/" .joy/project.yaml
    grep -q "^format: 99$" .joy/project.yaml

    run --separate-stderr joy ls
    [ "$status" -eq 1 ]
    [ "$output" = "" ]
    [ "$stderr" = "Error: this project needs a newer joy: install the update" ]

    run --separate-stderr joy add task "Nothing is written either"
    [ "$status" -eq 1 ]
    [[ "$stderr" == *"install the update"* ]]
    [[ "$stderr" != *"Caused by"* ]]
    [ "$(ls .joy/items | wc -l)" -eq 1 ]
}

@test "a project in member files says its format first, one from before says none" {
    setup_human_auth
    [[ "$(head -1 .joy/project.yaml)" =~ ^format:\ [0-9]+$ ]]
}
