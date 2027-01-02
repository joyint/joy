#!/usr/bin/env bats

# `joy plugins`: installing from a registry on this machine, and what a person,
# a manager and an AI member may do with a plugin. The plugin is the example of
# the plugins workspace, which creates items and so has to be a member.

load setup

REPO="$BATS_TEST_DIRNAME/../../.."
EXAMPLE="$REPO/plugins/target/wasm32-wasip2/release/example.wasm"
REGISTRY_TOOL="$(dirname "$JOY_BIN")/examples/registry"

INSTALLED=".local/share/joy/plugins/example/example.wasm"

# Delegations go to the keychain of the machine, which a case may not touch.
only_on_linux() {
    [ "$(uname)" = Linux ] || skip "the keychain of this system is the person's own"
}

# A registry with the example in version $1, signed with a key of this case.
publish() {
    python3 - "$EXAMPLE" "$1" "$TEST_DIR/example-$1.wasm" <<'PY'
import sys
source, version, target = sys.argv[1:]
module = open(source, "rb").read()
assert b"1.2.3" in module and len(version) == 5
open(target, "wb").write(module.replace(b"1.2.3", version.encode()))
PY
    [ -n "${SEED:-}" ] || SEED="$(openssl rand -hex 32)"
    JOY_PLUGIN_SIGNING_KEY="$SEED" "$REGISTRY_TOOL" "$TEST_DIR/registry" "$TEST_DIR/example-$1.wasm" >/dev/null
}

start_registry() {
    publish 1.2.3
    python3 - "$TEST_DIR/registry" > "$TEST_DIR/registry.port" 2>/dev/null 3>&- <<'PY' &
import functools, http.server, sys
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=sys.argv[1])
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
print(server.server_address[1], flush=True)
server.serve_forever()
PY
    echo $! >> "$TEST_DIR/server.pids"
    while [ ! -s "$TEST_DIR/registry.port" ]; do
        kill -0 "$(tail -1 "$TEST_DIR/server.pids")" || return 1
    done
    REGISTRY="http://127.0.0.1:$(cat "$TEST_DIR/registry.port")"
    mkdir -p "$XDG_CONFIG_HOME/joy"
    printf 'plugins:\n  registry: %s\n' "$REGISTRY" > "$XDG_CONFIG_HOME/joy/config.yaml"
}

put_example() {
    mkdir -p "$(dirname "$INSTALLED")"
    cp "$EXAMPLE" "$INSTALLED"
}

state_of_example() {
    joy plugins ls --json | jq -r ".data[] | select(.id == \"example\") | $1"
}

@test "a plugin is installed, updated and removed without a project" {
    start_registry
    run joy plugins install example
    [ "$status" -eq 0 ]
    [[ "$output" == *"Installed Example 1.2.3"*"vendor unknown"* ]]
    [ -f "$INSTALLED" ]
    [ "$(state_of_example .version)" = 1.2.3 ]
    [ "$(state_of_example .permission)" = open ]

    run joy plugins install example
    [ "$status" -ne 0 ]
    [[ "$output" == *"installed already"* ]]

    run joy plugins update
    [ "$status" -eq 0 ]
    [[ "$output" == *"example is up to date."* ]]

    publish 1.2.4
    run joy plugins update
    [ "$status" -eq 0 ]
    [[ "$output" == *"Updated example from 1.2.3 to 1.2.4."* ]]
    [ "$(state_of_example .version)" = 1.2.4 ]
    run joy plugins update example --json
    [ "$status" -eq 0 ]
    [ "$(echo "$output" | jq -c '.data[0] | [.id, .version, .changed]')" = '["example","1.2.4",false]' ]

    run joy plugins remove example
    [ "$status" -eq 0 ]
    [ ! -e "$INSTALLED" ]
    run joy plugins remove example
    [ "$status" -ne 0 ]
}

@test "a plugin is installed from a file" {
    run joy plugins install "$EXAMPLE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Installed Example"* ]]
    [ -f "$INSTALLED" ]
    run joy plugins install "$EXAMPLE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"installed already"* ]]
    run joy plugins install "$TEST_DIR/none.wasm"
    [ "$status" -ne 0 ]
    [[ "$output" == *"is no file"* ]]
}

@test "a file the registry's list does not name is not installed" {
    start_registry
    echo changed >> registry/example/1.2.3/example.wasm
    run joy plugins install example
    [ "$status" -ne 0 ]
    [[ "$output" == *"is not the file the list of plugins names"* ]]
    [ ! -e "$INSTALLED" ]

    run joy plugins install other
    [ "$status" -ne 0 ]
    [[ "$output" == *"has no plugin other"* ]]
    run joy plugins update example
    [ "$status" -ne 0 ]
    [[ "$output" == *"there is no plugin example"* ]]
}

@test "a manager adds a plugin to the project and takes it out" {
    only_on_linux
    setup_human_auth
    put_example
    run joy plugins enable example
    [ "$status" -ne 0 ]
    [[ "$output" == *"needs a permission first"* ]]
    [ "$(state_of_example .member)" = false ]

    echo y | pty_run "joy plugins enable example --passphrase '$TEST_PASSPHRASE'" > said 2>&1 || { cat said; return 1; }
    grep -q "Allow?" said
    grep -q "example is a member of this project now" said
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "allowed true" ]
    members_grep -q example

    run joy plugins disable example --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"no longer a member"* ]]
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "allowed false" ]
    run joy plugins disable example
    [ "$status" -eq 0 ]
    [ "$(state_of_example .permission)" = refused ]
}

@test "enable answers nothing where the manager cannot be proven" {
    only_on_linux
    setup_human_auth
    put_example
    echo y | pty_run "joy plugins enable example --passphrase 'wrong words that open nothing at all'" > said 2>&1 && return 1
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "open false" ]
}

@test "enable --force needs no terminal, and a proven manager" {
    only_on_linux
    setup_human_auth
    put_example
    DEV_OTP="$(joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" 2>&1 | extract_otp)"
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"

    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy plugins enable example --force --passphrase "$DEV_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "open false" ]

    act_as_founder
    run joy plugins enable example --force --passphrase "wrong words that open nothing at all"
    [ "$status" -ne 0 ]
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "open false" ]
    run joy plugins enable example --force --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "allowed true" ]

    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy plugins disable example --passphrase "$DEV_PASSPHRASE"
    [ "$status" -ne 0 ]
    [ "$(state_of_example .member)" = true ]
}

@test "a member plugin runs for the person who proves themself" {
    only_on_linux
    start_registry
    printf example > registry/version
    git remote add origin "$REGISTRY/acme/api.git"
    setup_human_auth
    put_example
    run joy example get "$REGISTRY/index.json"
    [ "$status" -ne 0 ]
    joy plugins enable example --force --passphrase "$TEST_PASSPHRASE"
    run joy example get "$REGISTRY/index.json"
    [ "$status" -eq 0 ]
    [[ "$output" == *"200"*'"plugins"'* ]]
    joy plugins disable example --passphrase "$TEST_PASSPHRASE"
    run joy example get "$REGISTRY/index.json"
    [ "$status" -eq 0 ]
}

@test "an AI member neither allows nor disables a plugin" {
    only_on_linux
    setup_human_auth
    put_example
    setup_ai_session testai
    for command in "enable example" "enable example --force" "disable example"; do
        # shellcheck disable=SC2086
        run joy plugins $command
        [ "$status" -ne 0 ]
        [[ "$output" == *"only a person"* ]]
    done
    [ "$(state_of_example '[.permission, .member] | join(" ")')" = "open false" ]
}
