#!/usr/bin/env bats
# Forge-connector alias resolution end to end: a member enrolled under their
# PRIMARY address keeps working when the clone's git config carries GitHub's
# noreply alias.
#
# That git config is only a PREFILL: the address joy OFFERS on a machine not
# told who acts. So every case is a CLONE (`forget_this_device`): the project
# travels, the device's pin and sessions do not; otherwise the pin would answer
# first. The forge boundary is two MARKED STUBS: gh as a source of a TOKEN, and
# the fake forge API on loopback. Everything else is the real product path.

load setup
load forge_fake

FOUNDER_PASSPHRASE="correct horse battery staple extra words"
ALICE_PASSPHRASE="alpha bravo charlie delta echo foxtrot"

extract_otp() {
    echo "$1" | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1
}

# The forge boundary: gh names the login and hands out a TOKEN, and the fake API
# answers the one read the connector makes with it.
install_gh_stub() {
    start_fake_forge
    point_forge_at_fake github.test github
    printf 'alice@example.com' > "$FAKE_FORGE_DIR/email"
    install_gh_token_stub "gho_alias-test-token"
    # gh's config names the signed-in login, offline
    export GH_CONFIG_DIR="$TEST_DIR/gh-config"
    mkdir -p "$GH_CONFIG_DIR"
    printf 'github.test:\n    user: alice-login\n' > "$GH_CONFIG_DIR/hosts.yml"
}

setup_project_with_alice() {
    joy init --name "Forge Alias" --acronym FA
    joy auth init --passphrase "$FOUNDER_PASSPHRASE"
    local out
    out=$(joy project member add alice@example.com --passphrase "$FOUNDER_PASSPHRASE")
    local otp
    otp=$(extract_otp "$out")
    [ -n "$otp" ]
    joy auth --otp "$otp" --user alice@example.com --passphrase "$ALICE_PASSPHRASE"
    # a GitHub remote makes the GitHub connector the responsible one
    git remote add origin git@github.test:example/forge-alias.git
}

@test "a member behind a github alias keeps working via the forge plugin" {
    setup_project_with_alice
    install_gh_stub

    # alice's own clone: it carries GitHub's privacy alias (gh auth setup-git)
    # and knows nothing about who acts here yet
    forget_this_device
    git config user.email "777+alice-login@users.noreply.github.test"

    # login resolves through the connector chain: alias -> the GitHub connector
    # -> gh's token (stub) -> the forge (fake) -> alice@example.com -> member
    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]

    run joy add idea "written behind the alias"
    [ "$status" -eq 0 ]

    run grep -rl "users.noreply.github.test" .joy/items
    [ "$status" -ne 0 ]
    grep -q "created_by: alice@example.com" .joy/items/*.yaml
}

@test "without a responsible plugin the alias stays a stranger" {
    setup_project_with_alice
    # NO gh stub, NO gh config: the connector answers, but can vouch for no
    # addresses, so the resolution fails.
    export GH_CONFIG_DIR="$TEST_DIR/empty-gh-config"
    forget_this_device
    git config user.email "777+alice-login@users.noreply.github.test"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]

    # so nobody acts here, and the write is refused as well. The refused login
    # left no session and no pin, and git config names nobody, so exactly ONE
    # sentence a write can answer with: name yourself. Asserting it by name
    # keeps a regression in that sentence from passing as a refusal.
    run joy add idea "should be refused"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
}

@test "joy init refuses a forge alias as founder identity" {
    # capture guard: the alias must never become a member key; the refusal comes
    # BEFORE anything is written
    start_fake_forge
    point_forge_at_fake github.test github
    git remote add origin git@github.test:example/fresh.git
    git config user.email "777+alice-login@users.noreply.github.test"
    run joy init --name "Alias Init" --acronym AL
    [ "$status" -ne 0 ]
    [[ "$output" == *"forge alias address"* ]]
    [ ! -d .joy ]
}

@test "a local-only project never consults any plugin" {
    joy init --name "Local Only" --acronym LO
    joy auth init --passphrase "$FOUNDER_PASSPHRASE"
    forget_this_device
    git config user.email "stranger@example.com"
    run joy auth --passphrase "$FOUNDER_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]

    run joy add idea "stranger writes"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
}

@test "a legacy alias member key resolves back to the actor (direction two)" {
    # The project was FOUNDED under the alias while the repo had no remote, so
    # no plugin was responsible and nothing could judge the address. The member
    # key in project.yaml IS the alias.
    git config user.email "777+alice-login@users.noreply.github.test"
    joy init --name "Legacy Alias" --acronym LA
    joy auth init --passphrase "$FOUNDER_PASSPHRASE"
    members_grep -q "777+alice-login@users.noreply.github.test"

    # Later the repo gets its GitHub remote and the person's clone uses the
    # PRIMARY address. The plugin ATTRIBUTES the alias member key (pure resolve)
    # and matches it to the signed-in actor.
    git remote add origin git@github.test:example/legacy-alias.git
    install_gh_stub
    forget_this_device
    git config user.email alice@example.com

    run joy auth --passphrase "$FOUNDER_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy add idea "acting as primary against an alias member key"
    [ "$status" -eq 0 ]
}

# The tea STUB: the Gitea forge boundary, same shape as the gh one. tea hands
# out a TOKEN through its credential helper (`tea login helper get`), and the
# fake API answers the read the connector makes with it.
install_tea_stub() {
    start_fake_forge
    point_forge_at_fake codeberg.test gitea
    printf 'alice@example.com' > "$FAKE_FORGE_DIR/email"
    STUB_DIR="$TEST_DIR/stub-bin"
    mkdir -p "$STUB_DIR"
    cat > "$STUB_DIR/tea" <<'STUB'
#!/bin/sh
case "$*" in
"login helper get")
    cat >/dev/null
    echo "username=alice-login"
    echo "password=gta_alias-test-token"
    ;;
*) exit 1 ;;
esac
STUB
    make_program "$STUB_DIR/tea"
    export PATH="$STUB_DIR:$PATH"
    # tea's config names the signed-in login and its instance, offline
    export TEA_CONFIG_DIR="$TEST_DIR/tea-config"
    mkdir -p "$TEA_CONFIG_DIR"
    printf 'logins:\n- name: codeberg\n  url: https://codeberg.test/\n  user: alice-login\n' \
        > "$TEA_CONFIG_DIR/config.yml"
}

@test "a member behind a codeberg alias keeps working via the gitea plugin" {
    setup_project_with_alice
    git remote remove origin
    git remote add origin git@codeberg.test:example/forge-alias.git
    install_tea_stub

    forget_this_device
    git config user.email "alice-login@noreply.codeberg.test"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]

    run joy add idea "written behind the codeberg alias"
    [ "$status" -eq 0 ]

    run grep -rl "noreply.codeberg.test" .joy/items
    [ "$status" -ne 0 ]
    grep -q "created_by: alice@example.com" .joy/items/*.yaml
}

# The same person, twice in the project: enrolled under one address and still
# invited under another. The forge vouches for BOTH, pending one FIRST, so order
# cannot be what decides who the caller is.
@test "an enrolled member wins over an open invitation for the same person" {
    setup_project_with_alice
    # the founder speaks the invitation (alice holds no manage), which means
    # naming the founder: alice is who this device acts as now
    act_as test@example.com "$FOUNDER_PASSPHRASE"
    joy project member add alice-second@example.com --passphrase "$FOUNDER_PASSPHRASE"
    install_gh_stub
    printf 'alice-second@example.com,alice@example.com' > "$FAKE_FORGE_DIR/email"
    forget_this_device
    git config user.email "777+alice-login@users.noreply.github.test"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy add idea "the enrolled entry wins"
    [ "$status" -eq 0 ]

    grep -q "created_by: alice@example.com" .joy/items/*.yaml
    run grep -rl "alice-second@example.com" .joy/items
    [ "$status" -ne 0 ]
}

@test "the legacy alias form without a numeric id resolves too" {
    setup_project_with_alice
    install_gh_stub
    forget_this_device
    git config user.email "alice-login@users.noreply.github.test"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy add idea "legacy alias form"
    [ "$status" -eq 0 ]

    grep -q "created_by: alice@example.com" .joy/items/*.yaml
    run grep -rl "users.noreply.github.test" .joy/items
    [ "$status" -ne 0 ]
}

# No instance lives in the code: the host comes from gh's own config, and the
# alias is matched by SHAPE, so an Enterprise Server on any domain works.
@test "an enterprise host from gh's own config is claimed" {
    setup_project_with_alice
    install_gh_stub
    printf 'github.test:\n    user: alice-login\nghe.example.com:\n    user: alice-login\n' \
        > "$GH_CONFIG_DIR/hosts.yml"
    git remote remove origin
    git remote add origin git@ghe.example.com:example/forge-alias.git
    rm "$XDG_CONFIG_HOME/joy/forges.yaml"
    run -0 joy-forge github claims --remote git@ghe.example.com:example/forge-alias.git
    [ "$output" = '{"claims":true}' ]
    point_forge_at_fake ghe.example.com github
    forget_this_device
    git config user.email "777+alice-login@users.noreply.ghe.example.com"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy add idea "enterprise host"
    [ "$status" -eq 0 ]
    grep -q "created_by: alice@example.com" .joy/items/*.yaml
}

# ...and a lookalike host nobody is signed in to is NOT claimed, so the address
# stays a stranger.
@test "a lookalike host is not claimed by the github plugin" {
    setup_project_with_alice
    install_gh_stub
    git remote remove origin
    git remote add origin git@github.test.evil.example:example/forge-alias.git
    forget_this_device
    git config user.email "777+alice-login@users.noreply.github.test.evil.example"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]

    # The lookalike host placed nobody, so nobody acts here and the write asks
    # the caller to name themselves.
    run joy add idea "should be refused"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not signed in"* ]]
}

install_glab_stub() {
    start_fake_forge
    point_forge_at_fake gitlab.test gitlab
    printf 'alice@example.com' > "$FAKE_FORGE_DIR/email"
    STUB_DIR="$TEST_DIR/stub-bin"
    mkdir -p "$STUB_DIR"
    # glab hands out a TOKEN through its credential helper; `glab auth token`
    # does not exist.
    cat > "$STUB_DIR/glab" <<'STUB'
#!/bin/sh
case "$*" in
"auth credential-helper get")
    cat >/dev/null
    echo "username=oauth2"
    echo "password=glpat_alias-test-token"
    ;;
*) exit 1 ;;
esac
STUB
    make_program "$STUB_DIR/glab"
    export PATH="$STUB_DIR:$PATH"
    export GLAB_CONFIG_DIR="$TEST_DIR/glab-config"
    mkdir -p "$GLAB_CONFIG_DIR"
    printf 'hosts:\n  gitlab.test:\n    user: alice-login\n' > "$GLAB_CONFIG_DIR/config.yml"
}

# GitLab's alias carries a dash where GitHub's carries a plus.
@test "a member behind a gitlab alias keeps working via the gitlab plugin" {
    setup_project_with_alice
    git remote remove origin
    git remote add origin git@gitlab.test:example/forge-alias.git
    install_glab_stub
    forget_this_device
    git config user.email "4711-alice-login@users.noreply.gitlab.test"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy add idea "written behind the gitlab alias"
    [ "$status" -eq 0 ]

    run grep -rl "users.noreply.gitlab.test" .joy/items
    [ "$status" -ne 0 ]
    grep -q "created_by: alice@example.com" .joy/items/*.yaml
}

# The session is stored under the member key, not under whatever the caller was
# holding: --user must carry through to the lookup, or status reports
# unauthenticated right after a good login. The clone's alias is the prefill
# `--user` overrides.
@test "joy auth --user carries through to the session lookup" {
    setup_project_with_alice
    install_gh_stub
    forget_this_device
    git config user.email "777+alice-login@users.noreply.github.test"

    run joy auth --user alice@example.com --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy auth status --json
    [ "$status" -eq 0 ]
    [[ "$output" == *'"authenticated":true'* ]]
    [[ "$output" == *'"member":"alice@example.com"'* ]]

    run joy add idea "written after --user"
    [ "$status" -eq 0 ]
    grep -q "created_by: alice@example.com" .joy/items/*.yaml
}
