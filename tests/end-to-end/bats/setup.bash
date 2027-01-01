#!/usr/bin/env bash
# Common setup of the bats end-to-end tests (`just test-end-to-end`). Sources:
# https://bats-core.readthedocs.io/

# Require bats >= 1.5.0 so `run` accepts result-asserting flags (e.g. `run -0`,
# `run --separate-stderr`) without a BW02 warning. Loaded by every test file via
# `load setup`, so this applies project-wide.
bats_require_minimum_version 1.5.0

# The sign-ins of whoever runs this stay out of reach.
if [ "$(uname)" = Linux ] && [ -z "${KEY_STORE_CLOSED:-}" ]; then
    echo "start these tests with \`just test-end-to-end bats\`" >&2
    exit 1
fi

# The product under test: the release build of this workspace, the binary a
# person has. `just test-end-to-end` builds it first. A missing build fails the
# case; no other joy stands in for it.
JOY_BIN="${JOY_BIN:-${CARGO_TARGET_DIR:-$BATS_TEST_DIRNAME/../../../target}/release/joy}"
if [ ! -x "$JOY_BIN" ]; then
    echo "$JOY_BIN is not built; \`just test-end-to-end\` builds the release binaries" >&2
    exit 1
fi
export PATH="$(dirname "$JOY_BIN"):$PATH"

# Whether this is Windows, where the tests run in Git Bash.
on_windows() { [ "${OS:-}" = Windows_NT ]; }

# Make a script a program joy finds and starts by its name. Windows starts no
# script: there a program beside it runs it (run_script.rs).
RUN_SCRIPT="$(dirname "$JOY_BIN")/run-script.exe"
make_program() {
    chmod +x "$1"
    if on_windows; then cp "$RUN_SCRIPT" "$1.exe"; fi
}

# A case sees what CI sees: no terminal. Started from one, joy cuts its tables
# to that terminal's width and asks it for a passphrase where a case expects a
# refusal. So `joy` on a case's path is a few lines that start the binary in a
# session of its own (setsid), which has no terminal. A case that wants one says
# so (pty_run). Without setsid (macOS) nothing changes.
if command -v setsid >/dev/null 2>&1; then
    JOY_NO_TERMINAL_DIR="${BATS_RUN_TMPDIR:-${TMPDIR:-/tmp}}/joy-test-no-terminal"
    mkdir -p "$JOY_NO_TERMINAL_DIR"
    if [ ! -x "$JOY_NO_TERMINAL_DIR/joy" ]; then
        {
            printf '#!/bin/sh\n'
            printf 'if [ -n "${TEST_WANTS_TERMINAL:-}" ]; then exec "%s" "$@"; fi\n' "$JOY_BIN"
            # Its input neither: a terminal as standard input is taken as
            # someone who can be asked.
            printf 'if [ -t 0 ]; then exec setsid -w "%s" "$@" < /dev/null; fi\n' "$JOY_BIN"
            printf 'exec setsid -w "%s" "$@"\n' "$JOY_BIN"
        } > "$JOY_NO_TERMINAL_DIR/joy.$$"
        chmod 755 "$JOY_NO_TERMINAL_DIR/joy.$$"
        mv -f "$JOY_NO_TERMINAL_DIR/joy.$$" "$JOY_NO_TERMINAL_DIR/joy"
    fi
    export PATH="$JOY_NO_TERMINAL_DIR:$PATH"
fi

# A test inherits nothing of the developer's shell and session, as
# crates/joy-test-env does for the Rust tests: no JOY_ variable (except the
# suite's own JOY_BIN), no git identity variable, no token or config directory
# of a forge CLI, no OS credential store. The session bus is a path that cannot
# exist, so on Linux no Secret Service answers.
for name in $(compgen -e); do
    case "$name" in
        JOY_BIN) ;;
        JOY_*|GIT_AUTHOR_EMAIL|GIT_COMMITTER_EMAIL|EMAIL) unset "$name" ;;
        GH_TOKEN|GITHUB_TOKEN|GH_ENTERPRISE_TOKEN|GITHUB_ENTERPRISE_TOKEN) unset "$name" ;;
        GITLAB_TOKEN|GITEA_TOKEN|GH_CONFIG_DIR|GLAB_CONFIG_DIR|TEA_CONFIG_DIR) unset "$name" ;;
    esac
done
unset name
export DBUS_SESSION_BUS_ADDRESS=unix:path=/dev/null/no-session-bus

# Nor the developer's forge CLI: joy asks gh, glab and tea for the token they
# hold. A test finds stand-ins first: the three programs, installed and signed
# in nowhere. One directory per run, outside every test project; a case needing
# a gh that answers puts its own before it.
FORGE_CLI_STAND_INS="${BATS_RUN_TMPDIR:-${TMPDIR:-/tmp}}/joy-test-forge-clis"
mkdir -p "$FORGE_CLI_STAND_INS"
for name in gh glab tea; do
    if [ ! -x "$FORGE_CLI_STAND_INS/$name" ]; then
        printf '#!/bin/sh\nexit 1\n' > "$FORGE_CLI_STAND_INS/$name.$$"
        chmod 755 "$FORGE_CLI_STAND_INS/$name.$$"
        if on_windows; then cp "$RUN_SCRIPT" "$FORGE_CLI_STAND_INS/$name.exe"; fi
        mv -f "$FORGE_CLI_STAND_INS/$name.$$" "$FORGE_CLI_STAND_INS/$name"
    fi
done
unset name
export PATH="$FORGE_CLI_STAND_INS:$PATH"


# jq writes \r\n on Windows, which a case would read as part of the value.
if on_windows; then
    jq() { command jq -b "$@"; }
fi

TEST_PASSPHRASE="correct horse battery staple extra words"

# The address every project here is founded by. `setup` writes it into the
# sandbox git config, where `joy init` OFFERS it (git config is only a prefill),
# and `act_as_founder` names it to come back from acting as somebody else.
FOUNDER_EMAIL="test@example.com"

setup() {
    TEST_DIR="$(mktemp -d)"
    cd "$TEST_DIR" || exit 1
    git init --quiet
    git config user.email "$FOUNDER_EMAIL"
    git config user.name "Test User"
    # Isolate per-user state between tests: nothing of the person's own home
    # leaks into a test run.
    export HOME="$TEST_DIR"
    # The person's state lives outside the project, as on a real machine: joy
    # writes its telemetry file there on any command that asks the connector,
    # and inside the repository it would be an untracked project file. bats
    # removes the directory after the case.
    export XDG_STATE_HOME="$BATS_TEST_TMPDIR/state"
    export XDG_CONFIG_HOME="$TEST_DIR/.config"
    # Overriding HOME hides ~/.gitconfig but not /etc/gitconfig: a CI image with
    # a git identity there would make the MISSING-identity cases fail on the
    # runner. Ignoring the system file completes the isolation.
    export GIT_CONFIG_NOSYSTEM=1
    # On Windows git's home is these as well, and the person's (or the CI
    # runner's) own git identity would answer from there.
    if on_windows; then
        USERPROFILE="$(cygpath -w "$TEST_DIR")"
        export USERPROFILE
        unset HOMEDRIVE HOMEPATH
    fi
}

teardown() {
    if [ -f "$TEST_DIR/server.pids" ]; then
        while read -r pid; do kill "$pid" 2>/dev/null || true; done < "$TEST_DIR/server.pids"
    fi
    cd /
    rm -rf "$TEST_DIR"
    unset HOME
    unset XDG_STATE_HOME
    unset XDG_CONFIG_HOME
}

# Days are the person's local days: every case reads them in one zone, not the
# machine's.
export TZ=UTC

setup_human_auth() {
    joy init --name "Test Project" 2>/dev/null
    joy auth init --passphrase "$TEST_PASSPHRASE"
}

# A team chat to write into (default name Lounge): no chat exists until someone
# creates one.
new_team_chat() {
    joy chat new "${1:-Lounge}" --team --passphrase "$TEST_PASSPHRASE" >/dev/null
}

# Set up an AI member, create a token, authenticate the AI. After this, joy
# commands run as the AI member. Sets JOY_SESSION (SSH-agent pattern) and saves
# AI_TOKEN for re-auth.
setup_ai_session() {
    local ai_member="${1:-testai}"
    joy project member add "$ai_member" --passphrase "$TEST_PASSPHRASE" 2>/dev/null || true
    # joy auth token add wraps the token in double quotes; strip them for code
    # paths that pass AI_TOKEN to other commands as a bare value. `joy auth
    # --token` itself accepts both forms.
    AI_TOKEN=$(joy auth token add "$ai_member" --passphrase "$TEST_PASSPHRASE" | tr -d '"')
    eval $(joy auth --token "$AI_TOKEN")
    SAVED_JOY_SESSION="$JOY_SESSION"
}

DEV_PASSPHRASE="alpha bravo charlie delta echo foxtrot"

extract_otp() {
    grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}' | head -1
}

# Act as `member` from here on: name this repository's git config as them AND
# authenticate as them, opening their session.
#
# `resolve_identity` reads `git config user.email` (repository over global, over
# the forge account), so a bare `joy` command after this acts as `member`
# because THIS repository's git config names them. `joy auth --user` still
# matters: it makes the session `check_session` finds authenticated.
act_as() {
    local member="$1"
    local passphrase="$2"
    git config user.email "$member"
    joy auth --user "$member" --passphrase "$passphrase"
}

act_as_founder() {
    act_as "$FOUNDER_EMAIL" "$TEST_PASSPHRASE"
}

# A fresh clone, or a second machine: the project travels in the repository,
# this device's state does not. That state is the sessions and this checkout's
# LOCAL git config (a real clone has none: `user.email` lives in `.git/config`,
# which git never copies), so this unsets it too, or the founder's address from
# `setup()` would still answer.
forget_this_device() {
    rm -rf "$XDG_STATE_HOME/joy"
    git config --unset user.email 2>/dev/null || true
}

# Enrol another member (e.g. dev@example.com) by redeeming their invitation, the
# real flow: a manage member adds them (emitting an OTP), the invitee proves it.
# A fresh identity WITHOUT the OTP is refused (an invited slot cannot be claimed
# with a self-chosen key). Pass the OTP captured at `member add`, or set
# DEV_OTP. Switches back afterwards.
setup_member_auth() {
    local member="$1"
    local passphrase="$2"
    local otp="${3:-$DEV_OTP}"
    # The invitee names themselves with --user, as on their own machine; that
    # redemption does not touch this repository's git config, so
    # `act_as_founder` names the founder again for the bare commands that
    # follow.
    joy auth --otp "$otp" --user "$member" --passphrase "$passphrase"
    act_as_founder
}

switch_to_human() {
    unset JOY_SESSION
}

# Switch to AI identity (requires JOY_SESSION set by setup_ai_session).
switch_to_ai() {
    export JOY_SESSION="$SAVED_JOY_SESSION"
}

# Portable in-place sed. Args: <expr> <file...>. Works on BSD (macOS) and GNU
# because both accept `-i.bak`; the resulting `.bak` files are cleaned up
# afterwards.
sed_inplace() {
    local expr="$1"
    shift
    sed -i.bak "$expr" "$@"
    local f
    for f in "$@"; do
        rm -f "${f}.bak"
    done
}

# Run a shell command inside a real PTY, portably across BSD (macOS) and
# util-linux `script` flavours. Windows has no script(1): there pty_run.py gives
# the command a console through pywinpty.
PTY_RUN_PY="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/pty_run.py"
pty_run() {
    local cmd="export TEST_WANTS_TERMINAL=1; $1"
    if on_windows; then
        python -c 'import winpty' 2>/dev/null || skip "no pywinpty on this Windows, so no terminal to run in"
        python "$PTY_RUN_PY" "$(cygpath -w "$BASH")" "$cmd"
        return
    fi
    command -v script >/dev/null || skip "no script(1), so no terminal to run in"
    if script --version 2>&1 | grep -q util-linux; then
        script -qc "$cmd" /dev/null
    else
        script -q /dev/null sh -c "$cmd"
    fi
}

# Everything joy keeps about the project and its members, as one text:
# project.yaml and the member files under .joy/members. A test that asks "is
# this recorded for a member" greps this and does not have to know which file
# holds it.
members_text() {
    cat .joy/project.yaml .joy/members/*.yaml 2>/dev/null
}

# grep over members_text, with grep's own arguments: `members_grep -q X`.
members_grep() {
    members_text | grep "$@"
}

# Every event line joy keeps, as written at rest, one per line: `AT TARGET EVENT
# "DETAILS" [BY]`. Reads the .log files, the day-directory writer files and the
# flush files, so a test does not need to know which file holds it.
log_lines() {
    {
        cat .joy/logs/*.log 2>/dev/null || true
        cat .joy/logs/*.yaml .joy/logs/*/*.yaml 2>/dev/null | sed -nE \
            's/^- \{ at: "([^"]*)",( w: "[^"]*", n: [0-9]+,)? target: "([^"]*)", event: ([^,]*), by: "((\\.|[^"\\])*)"(, details: "((\\.|[^"\\])*)")? \}$/\1 \3 \4 "\8" [\5]/p'
    } | sort
}

# grep over log_lines, with grep's own arguments: `log_grep -q X`.
log_grep() {
    log_lines | grep "$@"
}

sha256_of() {
    if command -v sha256sum >/dev/null; then sha256sum | cut -d' ' -f1; else shasum -a 256 | cut -d' ' -f1; fi
}

# Move writer files of UTC day $1 to day $2 as if written then: the day line,
# event times and checksum follow, and a file already there for that writer gets
# the events appended. $3 narrows it to the files of one branch
# (`branch_writers`). A case cannot wait for a day to end.
age_log_day() {
    local from="$1" to="$2" glob="${3:-*}" f name dest events last by at sum
    mkdir -p ".joy/logs/$to"
    for f in .joy/logs/"$from"/$glob.yaml; do
        [ -f "$f" ] || continue
        name="$(basename "$f")"
        dest=".joy/logs/$to/$name"
        events="$TEST_DIR/.aged-events"
        {
            if [ -f "$dest" ]; then grep '^- ' "$dest"; fi
            grep '^- ' "$f" | sed -e "s/at: \"$from/at: \"$to/"
        } > "$events"
        last="$(tail -n 1 "$events")"
        by="$(printf '%s\n' "$last" | sed -E 's/.* by: ("([^"\\]|\\.)*").*/\1/')"
        at="$(printf '%s\n' "$last" | sed -E 's/^- \{ at: ("[^"]*").*/\1/')"
        sum="$( { sed -n 1p "$f"; echo "day: $to"; cat "$events"; } | sha256_of)"
        {
            sed -n 1p "$f"
            echo "day: $to"
            echo "checksum: { value: \"sha256:$sum\", by: $by, at: $at, events: $(wc -l < "$events" | tr -d ' ') }"
            echo "events:"
            cat "$events"
        } > "$dest"
        rm -f "$f" "$events"
    done
    rmdir ".joy/logs/$from" 2>/dev/null || true
}

# The file name prefix of the writer files of branch $1 (default: the branch
# checked out), for `age_log_day`'s third argument.
branch_writers() {
    local branch="${1:-$(git symbolic-ref --short HEAD)}"
    echo "$(printf '%s' "$branch" | sha256_of | cut -c1-8)-*"
}

# The name of the first AI member the project has, or nothing.
first_ai_member() {
    for f in .joy/members/*.yaml; do
        grep -q '^type: ai$' "$f" 2>/dev/null || continue
        identity_of "$f"
        return
    done
}

# The name a member file's member goes by: the one key under `identity`.
identity_of() {
    sed -n '/^identity:/{n;s/^  \([^:]*\):.*/\1/p;q;}' "$1"
}

# The file of one member, by address or by an AI member's name.
member_file() {
    for f in .joy/members/*.yaml; do
        if [ "$(identity_of "$f" 2>/dev/null)" = "$1" ]; then
            echo "$f"
            return 0
        fi
    done
    return 0
}

# A platform that runs jobs, as joy meets one: a local HTTPS server serving a
# public key at /.well-known/joy-platform-key, with a certificate from a CA this
# repository's git config trusts (http.sslCAInfo). joy honours that on Linux
# only, so a case needing a platform is skipped elsewhere. $1 names the platform
# among those of one case. Sets PLATFORM (its domain) and PLATFORM_KEY.
start_platform() {
    [ "$(uname)" = "Linux" ] || skip "a CA file from git config is honoured on Linux only"
    local dir="$TEST_DIR/platform-$1"
    mkdir -p "$dir/.well-known"
    openssl genpkey -algorithm ed25519 -out "$dir/platform.pem" 2>/dev/null
    PLATFORM_KEY=$(openssl pkey -in "$dir/platform.pem" -pubout -outform DER | tail -c 32 | od -An -tx1 | tr -d " \n")
    echo "$PLATFORM_KEY" > "$dir/.well-known/joy-platform-key"
    if [ ! -f "$TEST_DIR/ca.pem" ]; then
        openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=joy test CA" \
            -keyout "$TEST_DIR/ca.key" -out "$TEST_DIR/ca.pem" 2>/dev/null
        git config http.sslCAInfo "$TEST_DIR/ca.pem"
    fi
    openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
        -keyout "$dir/tls.key" -out "$dir/tls.csr" 2>/dev/null
    printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n' > "$dir/tls.ext"
    openssl x509 -req -in "$dir/tls.csr" -CA "$TEST_DIR/ca.pem" -CAkey "$TEST_DIR/ca.key" \
        -CAcreateserial -days 1 -extfile "$dir/tls.ext" -out "$dir/tls.crt" 2>/dev/null
    python3 - "$dir" > "$dir/port" 2> "$dir/server.log" <<'PY' &
import http.server, ssl, sys, os, functools
root = sys.argv[1]
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=root)
server = http.server.HTTPServer(("127.0.0.1", 0), handler)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(os.path.join(root, "tls.crt"), os.path.join(root, "tls.key"))
server.socket = ctx.wrap_socket(server.socket, server_side=True)
print(server.server_address[1], flush=True)
server.serve_forever()
PY
    echo $! >> "$TEST_DIR/server.pids"
    while [ ! -s "$dir/port" ]; do
        kill -0 "$(tail -1 "$TEST_DIR/server.pids")" || { cat "$dir/server.log"; return 1; }
    done
    PLATFORM="localhost:$(cat "$dir/port")"
}

add_platform() {
    start_platform "${1:-one}"
    joy project member add --platform "https://$PLATFORM" --passphrase "$TEST_PASSPHRASE" >/dev/null
}

board_id() {
    joy board ls --json | jq -r --arg n "$1" '.data.boards[] | select(.title == $n) | .id' | head -1
}

job_id() {
    joy board show jobs --json | jq -r --arg t "$1" '.data.groups[].items[] | select(.title == $t) | .id' | head -1
}

# The local day N days from today, as YYYY-MM-DD: BSD date (macOS) counts
# with -v, GNU date (Linux, Git Bash) with -d.
day_from_today() {
    if date -v+0d >/dev/null 2>&1; then
        date -v"$(printf '%+d' "$1")d" +%Y-%m-%d
    else
        date -d "$1 days" +%Y-%m-%d
    fi
}

# Put lines before the first one that starts with a word: sed's \n in a
# replacement is GNU only. Args: <word> <lines> <file>.
lines_before() {
    LINES_BEFORE="$2" awk -v word="$1" '!done && index($0, word) == 1 { print ENVIRON["LINES_BEFORE"]; done = 1 } { print }' "$3" > "$3.new"
    mv "$3.new" "$3"
}

# Put lines after the first one that is exactly a word. Args: <word> <lines>
# <file>.
lines_after() {
    LINES_AFTER="$2" awk -v word="$1" '{ print } !done && $0 == word { print ENVIRON["LINES_AFTER"]; done = 1 }' "$3" > "$3.new"
    mv "$3.new" "$3"
}

# The time a file was last written, in seconds: GNU stat, else BSD stat.
mtime_of() {
    stat -c %Y "$1" 2>/dev/null || stat -f %m "$1"
}

close_an_item() {
    local id
    id=$(joy add task "Done" --allow-duplicate)
    joy status "$id" open >/dev/null
    joy start "$id" >/dev/null
    joy submit "$id" >/dev/null
    joy close "$id" >/dev/null
}
