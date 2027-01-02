#!/usr/bin/env bash
# The forge boundary for the end-to-end tests: a small server on 127.0.0.1 plus
# settings that point one host at it. `gh` stays a stub too, only as a source of
# a TOKEN, never an HTTP client.

# Start the fake forge. Sets FAKE_FORGE_DIR, FAKE_FORGE_PORT and
# FAKE_FORGE_BASE.
start_fake_forge() {
    FAKE_FORGE_DIR="$TEST_DIR/fake-forge"
    mkdir -p "$FAKE_FORGE_DIR"
    : > "$FAKE_FORGE_DIR/calls"
    : > "$FAKE_FORGE_DIR/release_body"
    : > "$FAKE_FORGE_DIR/authorization"
    # fd 3 is bats' own output stream: a child that keeps it open holds the
    # whole run open after the last test, so it is closed here along with the
    # two the server would write to.
    python3 "$BATS_TEST_DIRNAME/fake_forge.py" "$FAKE_FORGE_DIR" >/dev/null 2>&1 3>&- &
    FAKE_FORGE_PID=$!
    local waited=0
    while [ ! -s "$FAKE_FORGE_DIR/port" ] && [ "$waited" -lt 100 ]; do
        sleep 0.05
        waited=$((waited + 1))
    done
    [ -s "$FAKE_FORGE_DIR/port" ] || { echo "the fake forge did not start" >&2; return 1; }
    FAKE_FORGE_PORT="$(cat "$FAKE_FORGE_DIR/port")"
    FAKE_FORGE_BASE="http://127.0.0.1:$FAKE_FORGE_PORT"
    export FAKE_FORGE_DIR FAKE_FORGE_PORT FAKE_FORGE_BASE
}

stop_fake_forge() {
    [ -n "${FAKE_FORGE_PID:-}" ] && kill "$FAKE_FORGE_PID" 2>/dev/null
    FAKE_FORGE_PID=""
    return 0
}

# Point one host at the fake in the settings of the plugin `kind`, and allow the
# plugins. HOME and XDG_CONFIG_HOME are the test's own. Every other https server
# is out of reach.
point_forge_at_fake() {
    local host="${1:-github.test}" kind="${2:-github}"
    mkdir -p "$XDG_CONFIG_HOME/joy/plugins/$kind"
    cat > "$XDG_CONFIG_HOME/joy/plugins/$kind/config.yaml" <<YAML
servers:
- name: $host
  address: https://$host
  api-address: $FAKE_FORGE_BASE
YAML
    export JOY_PLUGINS_ALLOWED=github,gitlab,gitea
    export https_proxy=http://127.0.0.1:1
}

# The same for the connector `joy-forge`, which reads forges.yaml.
point_connector_at_fake() {
    local host="${1:-github.test}" kind="${2:-github}"
    mkdir -p "$XDG_CONFIG_HOME/joy"
    cat > "$XDG_CONFIG_HOME/joy/forges.yaml" <<YAML
- host: $host
  kind: $kind
  api_base: $FAKE_FORGE_BASE
YAML
}

# The gh stub: a TOKEN source and nothing else. It is signed in to the hosts
# after the token, github.test by default.
install_gh_token_stub() {
    local token="${1:-gho_test-token}" hosts="" host
    shift || true
    for host in "${@:-github.test}"; do
        hosts="$hosts${hosts:+,}\"$host\":[{\"active\":true,\"login\":\"alice-login\"}]"
    done
    STUB_DIR="$TEST_DIR/stub-bin"
    mkdir -p "$STUB_DIR"
    cat > "$STUB_DIR/gh" <<STUB
#!/bin/sh
case "\$1 \$2" in
"auth token") echo "$token" ;;
"auth status") echo '{"hosts":{$hosts}}' ;;
*) exit 1 ;;
esac
STUB
    make_program "$STUB_DIR/gh"
    export PATH="$STUB_DIR:$PATH"
}

# The files that load this helper end every case by stopping the fake first,
# then doing what setup.bash's teardown does. `load setup` runs before `load
# forge_fake`, so this definition is the one bats calls; otherwise a server
# would outlive the run.
teardown() {
    stop_fake_forge
    # a case that trimmed the PATH hands the real one back before anything here
    # runs
    if [ -n "${SAVED_PATH:-}" ]; then
        PATH="$SAVED_PATH"
        export PATH
        unset SAVED_PATH
    fi
    cd /
    rm -rf "$TEST_DIR"
    unset HOME
    unset XDG_STATE_HOME
    unset XDG_CONFIG_HOME
}
