#!/usr/bin/env bats

load setup

@test "joy ai tutorial prints the AI tutorial" {
    run joy ai tutorial
    [ "$status" -eq 0 ]
    [[ "$output" == *"Joy AI Tutorial"* ]]
    [[ "$output" == *"Session start"* ]]
    [[ "$output" == *"Authentication"* ]]
    [[ "$output" == *"Capabilities and gates"* ]]
    [[ "$output" == *"Workflow"* ]]
    [[ "$output" == *"Commit messages"* ]]
    [[ "$output" == *"Minimum AI hygiene"* ]]
    [[ "$output" == *"joy auth --token"* ]]
    [[ "$output" == *"session_env"* ]]
    [[ "$output" == *"Delegated-By"* ]]
    [[ "$output" == *"validity"* ]]
    [[ "$output" == *"accepted"* ]]
    [[ "$output" == *"--replaced-by"* ]]
    [[ "$output" == *"Forge contacts"* ]]
    [[ "$output" == *"joy forge login"* ]]
    [[ "$output" == *"delegation session"* ]]
    # The stable state words an agent reads off a failed contact.
    [[ "$output" == *"needs_sign_in"* ]]
    [[ "$output" == *"needs_host_trust"* ]]
    [[ "$output" == *"rate_limited"* ]]
    [[ "$output" == *"offline"* ]]
    [[ "$output" == *"plugin_missing"* ]]
}

@test "joy --help footer points AI tools at joy ai tutorial" {
    run joy --help
    [ "$status" -eq 0 ]
    [[ "$output" == *"joy ai tutorial"* ]]
}
