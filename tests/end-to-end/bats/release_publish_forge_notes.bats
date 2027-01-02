#!/usr/bin/env bats
# The release notes reach the forge: a release may already exist when publish
# runs (made by a tag-triggered forge workflow, or by an earlier publish that
# failed after pushing) and carries only the installer section. The notes must
# land anyway, above what is there, and a second run must not repeat them.
#
# The plugin speaks REST, so the forge
# boundary is the fake API and gh only a source of a TOKEN. The fake is
# STATEFUL: what a PATCH writes, the next GET reports, so idempotence is
# observed as the forge would show it.

load setup
load forge_fake

# A project with a real remote, so publish reaches the forge step instead of
# dying at git push.
#
# The remote URL is a GitHub one, which tells the plugin which repository the
# release belongs to; git's `pushurl` sends the push to a local bare repository,
# so nothing leaves the machine.
setup_publishable_project() {
    BARE="$TEST_DIR/origin.git"
    git init --bare --quiet "$BARE"
    joy init --name "Test" >/dev/null
    close_an_item
    git add -A
    git commit -m "init [no-item]" --quiet
    git remote add origin "https://github.test/example/demo.git"
    git config remote.origin.pushurl "$BARE"
    git push --quiet -u origin HEAD
    joy release record patch --description "Fixed the thing" --force >/dev/null
}

# The forge boundary: the fake API for the REST calls, gh for the token.
install_forge_stub() {
    start_fake_forge
    point_forge_at_fake github.test github
    printf '%s' "${1-}" > "$FAKE_FORGE_DIR/release_body"
    install_gh_token_stub "gho_release-test-token"
}

teardown_fake() {
    stop_fake_forge
}

@test "a release that does not exist yet is created with the notes" {
    setup_publishable_project
    install_forge_stub ""

    run -0 joy release publish --forge github
    grep -q "POST /repos/example/demo/releases" "$FAKE_FORGE_DIR/calls"
    grep -q "Fixed the thing" "$FAKE_FORGE_DIR/release_body"
    teardown_fake
}

@test "notes are prepended to a release the forge workflow already made" {
    setup_publishable_project
    install_forge_stub "## Install
run the installer"

    run -0 joy release publish --forge github
    grep -q "PATCH /repos/example/demo/releases/1" "$FAKE_FORGE_DIR/calls"
    run -1 grep -q "POST /repos/example/demo/releases " "$FAKE_FORGE_DIR/calls"

    run -0 cat "$FAKE_FORGE_DIR/release_body"
    [[ "$output" == *"Fixed the thing"* ]]
    [[ "$output" == *"## Install"* ]]
    before=${output%%## Install*}
    [[ "$before" == *"Fixed the thing"* ]]
    teardown_fake
}

@test "a second publish leaves the notes alone" {
    setup_publishable_project
    install_forge_stub "## Install"

    run -0 joy release publish --forge github
    first=$(cat "$FAKE_FORGE_DIR/release_body")

    : > "$FAKE_FORGE_DIR/calls"
    run -0 joy release publish --forge github
    run -1 grep -q "PATCH " "$FAKE_FORGE_DIR/calls"
    [ "$(cat "$FAKE_FORGE_DIR/release_body")" = "$first" ]
    teardown_fake
}

@test "publishing needs neither curl nor gh on the API path" {
    setup_publishable_project
    start_fake_forge
    point_forge_at_fake github.test github
    : > "$FAKE_FORGE_DIR/release_body"
    # No gh and no curl exist at all: the PATH holds only joy and the few tools this case needs, so a gh or curl on
    # the developer's machine cannot answer for the plugin.
    mkdir -p "$TEST_DIR/min-bin"
    for tool in git grep; do
        ln -sf "$(command -v "$tool")" "$TEST_DIR/min-bin/$tool"
    done
    SAVED_PATH="$PATH"
    PATH="$(dirname "$JOY_BIN"):$TEST_DIR/min-bin"
    export PATH SAVED_PATH
    run -1 command -v gh
    run -1 command -v curl
    # the token is the forge's own variable, which is what a person or a CI
    # runner exports
    export GH_ENTERPRISE_TOKEN="gho_only-in-the-environment"

    run -0 joy release publish --forge github
    PATH="$SAVED_PATH"
    grep -q "POST /repos/example/demo/releases" "$FAKE_FORGE_DIR/calls"
    grep -q "Bearer gho_only-in-the-environment" "$FAKE_FORGE_DIR/authorization"
    teardown_fake
}

@test "the release goes to origin, whatever other remote comes first" {
    setup_publishable_project
    git remote add backup "https://github.test/example/backup.git"
    install_forge_stub ""

    run -0 joy release publish --forge github
    grep -q "POST /repos/example/demo/releases" "$FAKE_FORGE_DIR/calls"
    run -1 grep -q "/repos/example/backup/releases" "$FAKE_FORGE_DIR/calls"
    teardown_fake
}

@test "a token from stdin signs in, and signing out names a server or all" {
    start_fake_forge
    point_forge_at_fake github.test github

    run -1 joy github login --server github.test </dev/null
    [[ "$output" == *"--token-stdin"* ]]
    run -0 joy github login --server github.test --token-stdin --for create <<< "ghp_from-stdin"
    [[ "$output" == *"Signed in to github.test as alice-login"* ]]
    [[ "$output" != *"ghp_from-stdin"* ]]
    grep -q "Bearer ghp_from-stdin" "$FAKE_FORGE_DIR/authorization"

    run -1 joy github logout
    [[ "$output" == *"--server"*"--all"* ]]
    run -0 joy github logout --all
    [[ "$output" == *"Signed out of github.test as alice-login"* ]]
    teardown_fake
}

@test "a refused sign-in answers with a state word under --json" {
    start_fake_forge
    point_forge_at_fake github.test github

    run -1 --separate-stderr joy github login --server github.test --json </dev/null
    [ "$(jq -r '.data.state' <<< "$output")" = "needs_sign_in" ]
    [ "$(jq -r '.data.host' <<< "$output")" = "github.test" ]
    [[ "$(jq -r '.data.message' <<< "$output")" == *"--token-stdin"* ]]
    run -1 --separate-stderr joy github logout --json
    [ "$(jq -r '.data.state' <<< "$output")" = "error" ]

    unset JOY_PLUGINS_ALLOWED
    joy plugins disable github
    run -1 --separate-stderr joy github login --server github.test --json </dev/null
    [ "$(jq -r '.data.state' <<< "$output")" = "plugin_not_allowed" ]
    [ "$(jq -r '.data.action' <<< "$output")" = "run \`joy plugins enable github\`" ]
    joy init --name "Test" >/dev/null
    run -1 joy project set forge github
    [[ "$output" == *"GitHub is not allowed on this machine"* ]]
    teardown_fake
}
