#!/usr/bin/env bats

load setup

TEST_PASSPHRASE="correct horse battery staple extra words"

@test "joy auth init registers public key and salt" {
    joy init --name "Auth Test"
    run joy auth init --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authentication initialized"* ]]
    members_grep -q "verify_key:"
    members_grep -q "kdf_nonce:"
}

@test "joy auth init takes a short passphrase, one character is enough (JI-01A5-93)" {
    joy init --name "Auth Test"
    # The strength is shown while a passphrase is typed and never enforced; on
    # the flag nothing is shown and nothing is asked.
    run joy auth init --passphrase "q"
    [ "$status" -eq 0 ]
    [[ "$output" == *"RECOVERY KEY"* ]]
}

@test "joy auth init rejects unregistered member" {
    joy init --name "Auth Test"
    # Naming yourself is how a person says who they are; git config is only what
    # joy OFFERS them. A stranger who names themselves is told the project does
    # not know them.
    run joy auth init --user stranger@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]
}

@test "joy auth init rejects double initialization" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth init --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"already has authentication"* ]]
}

@test "joy auth authenticates with correct passphrase" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy deauth
    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authenticated as"* ]]
}

@test "joy auth rejects wrong passphrase" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy deauth
    run joy auth --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
}

@test "joy auth rejects member without auth init" {
    joy init --name "Auth Test"
    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not initialized"* ]]
}

@test "joy auth status shows active session after init" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth status
    [ "$status" -eq 0 ]
    [[ "$output" == *"Auth Status"* ]]
    [[ "$output" == *"Your session"* ]]
    [[ "$output" == *"Member:"* ]]
    [[ "$output" == *"Expires:"* ]]
}

@test "joy auth status shows no session after deauth" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy deauth
    run joy auth status
    [ "$status" -ne 0 ]
    [[ "$output" == *"No active session"* ]]
}

@test "joy auth status shows not initialized for new member" {
    joy init --name "Auth Test"
    run joy auth status
    [ "$status" -ne 0 ]
    [[ "$output" == *"not initialized"* ]]
}

@test "joy auth status can gate shell scripts on authentication state" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run bash -c 'if joy auth status >/dev/null 2>&1; then echo YES; else echo NO; fi'
    [ "$status" -eq 0 ]
    [[ "$output" == *"YES"* ]]
    joy deauth
    run bash -c 'if joy auth status >/dev/null 2>&1; then echo YES; else echo NO; fi'
    [ "$status" -eq 0 ]
    [[ "$output" == *"NO"* ]]
}

@test "joy deauth ends session" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy deauth
    [ "$status" -eq 0 ]
    [[ "$output" == *"Session ended"* ]]
}

@test "joy deauth is safe when no session exists" {
    joy init --name "Auth Test"
    run joy deauth
    [ "$status" -eq 0 ]
}

@test "joy auth reset clears own auth and session" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth reset --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authentication reset"* ]]
    ! members_grep -q "verify_key:"
    run joy auth init --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
}

@test "joy auth reset rejects wrong passphrase" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth reset --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
    members_grep -q "verify_key:"
}

@test "joy auth reset other member requires manage capability" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    DEV_OTP=$(joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" | extract_otp)
    # Dev cannot reset others (no manage capability). Redeeming the invitation
    # enrols dev; naming dev in this repository's git config is what makes the
    # bare command below act as dev.
    joy auth --otp "$DEV_OTP" --user dev@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    git config user.email dev@example.com
    run joy auth reset test@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
}

@test "joy auth reset other member as manage user" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    DEV_OTP=$(joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE" | extract_otp)
    joy auth --otp "$DEV_OTP" --user dev@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    act_as_founder
    run joy auth reset dev@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Authentication reset for dev@example.com"* ]]
    [[ "$output" == *"re-initialize"* ]]
}

@test "joy auth token add generates token for AI member" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    run --separate-stderr joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    # stdout is exactly the bare token in double quotes (no banner, no usage
    # hints). Quotes make chat clients treat the value as one atomic string, so
    # a visual line wrap cannot truncate it when an AI tool reads it back from
    # the chat.
    [[ "$output" == \"joy_t_*\" ]]
    # The redeem hint goes to stderr, not stdout, so it never pollutes a copied
    # or piped token.
    [[ "${stderr//joy.exe/joy}" == *"joy auth --token <TOKEN> --json"* ]]
}

@test "joy auth token add rejects non-AI member" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE"
    run joy auth token add dev@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not an AI member"* ]]
    [[ "$output" == *"known by its name"* ]]
    [[ "$output" != *"must start with"* ]]
}

@test "joy auth token add rejects unregistered AI member" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth token add unknown --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a registered project member"* ]]
}

@test "joy auth token add rejects wrong passphrase" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    run joy auth token add testai --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
}

@test "joy auth token add with TTL" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    # TTL is exposed through `--json`; plain stdout is just the bare token.
    run joy auth token add testai --passphrase "$TEST_PASSPHRASE" --ttl 8 --json
    [ "$status" -eq 0 ]
    [ "$(echo "$output" | jq -r '.data.ttl_hours')" = "8" ]
}

@test "joy auth delegation rotate replaces the keypair" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    local before
    before=$(members_grep delegation_verifier | head -1)
    run joy auth delegation rotate testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Rotated delegation for testai"* ]]
    local after
    after=$(members_grep delegation_verifier | head -1)
    [ "$before" != "$after" ]
}

@test "joy auth delegation rotate rejects when no delegation exists" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    run joy auth delegation rotate testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"No delegation"* ]]
}

@test "joy auth delegation ls lists registered delegations" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    run joy auth delegation ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"testai"* ]]
    [[ "$output" == *"OPERATOR"* ]]
}

@test "joy auth delegation ls reports empty backlog cleanly" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth delegation ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"No AI delegations registered"* ]]
}

@test "delegation token is multi-use within its TTL" {
    # The same token may be redeemed multiple times within its TTL, each
    # redemption producing an independent session.
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    TOKEN=$(joy auth token add testai --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')
    [ -n "$TOKEN" ]
    run joy auth --token "$TOKEN"
    [ "$status" -eq 0 ]
    run joy auth --token "$TOKEN"
    [ "$status" -eq 0 ]
}

@test "second redemption does not displace the first session" {
    # Redemptions from different shells produce independent sessions: a tool
    # that redeems the token later must not sign out a tool that redeemed it
    # earlier.
    setup_human_auth
    joy add task "Displacement target"
    ITEM=$(joy ls 2>/dev/null | grep Displacement | awk '{print $1}')

    setup_ai_session testai
    FIRST="$JOY_SESSION"

    eval $(joy auth --token "$AI_TOKEN")
    SECOND="$JOY_SESSION"
    [ -n "$FIRST" ]
    [ -n "$SECOND" ]
    [ "$FIRST" != "$SECOND" ]

    export JOY_SESSION="$FIRST"
    run joy comment "$ITEM" "first session still writes"
    [ "$status" -eq 0 ]
    grep -q "author: testai" .joy/items/${ITEM}-*.yaml

    export JOY_SESSION="$SECOND"
    run joy comment "$ITEM" "second session writes too"
    [ "$status" -eq 0 ]
}

@test "delegation token announces 24h default TTL" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    # Default TTL is observable through `--json`; plain stdout stays bare so the
    # operator can pipe the token straight to the AI.
    run joy auth token add testai --passphrase "$TEST_PASSPHRASE" --json
    [ "$status" -eq 0 ]
    [ "$(echo "$output" | jq -r '.data.ttl_hours')" = "24" ]
}

@test "a second sign-in replaces the first session" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    DEV_OTP=$(joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE" | extract_otp)
    # Dev redeems their invitation, which opens dev's session. There is one
    # session per project and device: the lead's is gone with it, and dev is who
    # acts now, whatever git config says.
    joy auth --otp "$DEV_OTP" --user dev@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    [ "$(ls "$XDG_STATE_HOME"/joy/sessions/*.json | wc -l)" -eq 1 ]
    run joy auth status
    [ "$status" -eq 0 ]
    [[ "$output" == *"dev@example.com"* ]]
    [[ "$output" == *"Expires:"* ]]
    act_as_founder
    [ "$(ls "$XDG_STATE_HOME"/joy/sessions/*.json | wc -l)" -eq 1 ]
    run joy auth status
    [ "$status" -eq 0 ]
    [[ "$output" == *"test@example.com"* ]]
    [[ "$output" == *"Expires:"* ]]
}

@test "deauth ends the one session" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    DEV_OTP=$(joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE" | extract_otp)
    joy auth --otp "$DEV_OTP" --user dev@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    git config user.email dev@example.com
    [ "$(ls "$XDG_STATE_HOME"/joy/sessions/*.json | wc -l)" -eq 1 ]
    joy deauth
    run joy auth status
    [[ "$output" == *"No active session for dev@example.com"* ]]
    [ "$(ls "$XDG_STATE_HOME"/joy/sessions/*.json 2>/dev/null | wc -l)" -eq 0 ]
    git config user.email "$FOUNDER_EMAIL"
    run joy auth status
    [[ "$output" == *"No active session for test@example.com"* ]]
}

@test "joy ai reset removes AI member and its auth data" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p .claude
    echo "# test" > .claude/CLAUDE.md
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    TOKEN=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" | tr -d '"')
    joy auth --token "$TOKEN"
    members_grep -q "claude"
    members_grep -q "verify_key"
    joy ai reset --tool claude --force
    ! members_grep -q "claude"
}

@test "joy ai reset removes all AI members when resetting all tools" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    joy project member add qwen --passphrase "$TEST_PASSPHRASE"
    members_grep -q "claude"
    members_grep -q "qwen"
    mkdir -p .claude .qwen
    touch .claude/CLAUDE.md .qwen/QWEN.md
    joy ai reset --force
    ! members_grep -q "claude"
    ! members_grep -q "qwen"
}

@test "AI session token rejected in different project" {
    mkdir -p project_a && cd project_a
    git init --quiet
    git config user.email "test@example.com"
    git config user.name "Test User"
    joy init --name "Project A" --acronym PRJA
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    TOKEN=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" \
        | tr -d '"')
    eval $(joy auth --token "$TOKEN")
    SESS="$JOY_SESSION"
    run env JOY_SESSION="$SESS" joy add task "Test in A"
    [ "$status" -eq 0 ]
    cd "$TEST_DIR"
    mkdir -p project_b && cd project_b
    git init --quiet
    git config user.email "test@example.com"
    git config user.name "Test User"
    joy init --name "Project B" --acronym PRJB
    # Project B does not initialize auth. Register claude as a member via a
    # direct yaml edit so the cross-project session isolation check runs without
    # the attestation-signing flow (which requires an authenticated manage
    # member).
    cat >> .joy/project.yaml <<'YAML'
  claude:
    capabilities: all
YAML
    run env JOY_SESSION="$SESS" joy add task "Test in B"
    [ "$status" -ne 0 ]
}

@test "project.yaml extra fields survive auth init" {
    joy init --name "Auth Test"
    echo 'release:' >> .joy/project.yaml
    echo '  version-files:' >> .joy/project.yaml
    echo '  - path: Cargo.toml' >> .joy/project.yaml
    echo '    key: package.version' >> .joy/project.yaml
    joy auth init --passphrase "$TEST_PASSPHRASE"
    members_grep -q "version-files"
    members_grep -q "Cargo.toml"
}

@test "project.yaml extra fields survive member add" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    echo 'custom_field: preserved' >> .joy/project.yaml
    joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE"
    members_grep -q "custom_field: preserved"
}

@test "project.yaml extra fields survive auth reset" {
    joy init --name "Auth Test"
    joy auth init --passphrase "$TEST_PASSPHRASE"
    echo 'custom_field: preserved' >> .joy/project.yaml
    joy auth reset --passphrase "$TEST_PASSPHRASE"
    members_grep -q "custom_field: preserved"
}

@test "full auth flow: init -> deauth -> auth -> status -> deauth" {
    joy init --name "Auth Flow"

    run joy auth init --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]

    run joy auth status
    [[ "$output" == *"Auth Status"* ]]
    [[ "$output" == *"Member:"* ]]

    joy deauth

    run joy auth status
    [[ "$output" == *"No active session"* ]]

    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]

    run joy auth status
    [[ "$output" == *"Auth Status"* ]]
    [[ "$output" == *"Member:"* ]]

    joy deauth
    run joy auth status
    [[ "$output" == *"No active session"* ]]
}

@test "joy auth passphrase preserves keypair and attestation (ADR-039)" {
    joy init --name "Passphrase Test" --acronym PT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    OTP=$(joy project member add alice@example.com --passphrase "$TEST_PASSPHRASE" \
        | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1)
    joy auth --otp "$OTP" --user alice@example.com --passphrase "alpha bravo charlie delta echo foxtrot"
    # Naming alice in this repository's git config is what makes the bare `joy
    # auth passphrase` below act as her.
    git config user.email alice@example.com

    # alice's capability block is multi-line (defaults exclude manage/delete, so
    # nine capability keys each render on their own line). Use a generous -A
    # range so the follow-up greps still reach verify_key and signature.
    OLD_PUB=$(grep "^    verify_key:" "$(member_file alice@example.com)" | awk '{print $NF}')
    OLD_ATT=$(grep "signature:" "$(member_file alice@example.com)" | head -1)
    OLD_WRAP=$(grep "^    seed_wrap:" "$(member_file alice@example.com)" | awk '{print $NF}')

    run joy auth passphrase \
        --passphrase "alpha bravo charlie delta echo foxtrot" \
        --new-passphrase "kilo lima mike november oscar papa"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Passphrase changed"* ]]

    # verify_key preserved (wrapped-seed model: the keypair derives from a
    # stable seed). seed_wrap rotates. Attestation is untouched.
    NEW_PUB=$(grep "^    verify_key:" "$(member_file alice@example.com)" | awk '{print $NF}')
    NEW_ATT=$(grep "signature:" "$(member_file alice@example.com)" | head -1)
    NEW_WRAP=$(grep "^    seed_wrap:" "$(member_file alice@example.com)" | awk '{print $NF}')
    [ "$OLD_PUB" = "$NEW_PUB" ]
    [ "$OLD_ATT" = "$NEW_ATT" ]
    [ "$OLD_WRAP" != "$NEW_WRAP" ]

    run joy auth --passphrase "kilo lima mike november oscar papa"
    [ "$status" -eq 0 ]
    joy deauth
    run joy auth --passphrase "alpha bravo charlie delta echo foxtrot"
    [ "$status" -ne 0 ]
}

@test "joy auth passphrase rejects wrong current passphrase" {
    joy init --name "Passphrase Test" --acronym PT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth passphrase \
        --passphrase "wrong wrong wrong wrong wrong wrong" \
        --new-passphrase "kilo lima mike november oscar papa"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
}

@test "joy auth passphrase rejects identical new passphrase" {
    joy init --name "Passphrase Test" --acronym PT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy auth passphrase \
        --passphrase "$TEST_PASSPHRASE" \
        --new-passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"must differ"* ]]
}

@test "joy ai rotate replaces delegation keypair on working state" {
    joy init --name "Rotate Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    OLD_TOKEN=$(joy auth token add testai --passphrase "$TEST_PASSPHRASE" \
        | grep -o 'joy_t_[A-Za-z0-9+/=]*' | head -1)
    OLD_PUB=$(members_grep -A2 "testai:" | grep delegation_verifier | sed 's/.*: //')

    run joy ai rotate testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Rotated delegation"* ]]
    [[ "$output" == *"invalidated"* ]]

    NEW_PUB=$(members_grep -A2 "testai:" | grep delegation_verifier | sed 's/.*: //')
    [ "$OLD_PUB" != "$NEW_PUB" ]
    members_grep -q "rotated:"

    NEW_TOKEN=$(joy auth token add testai --passphrase "$TEST_PASSPHRASE" \
        | grep -o 'joy_t_[A-Za-z0-9+/=]*' | head -1)
    run joy auth --token "$NEW_TOKEN"
    [ "$status" -eq 0 ]
    run joy auth --token "$OLD_TOKEN"
    [ "$status" -ne 0 ]
}

@test "joy auth token add bails on legacy delegation without salt" {
    joy init --name "Rotate Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy auth token add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    # Simulate a legacy entry by stripping delegation_salt from project.yaml.
    sed_inplace '/delegation_salt:/d' "$(member_file test@example.com)"

    run joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"Cannot issue a new token"* ]]
    [[ "$output" == *"joy auth delegation rotate"* ]]

    run joy ai rotate testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy auth token add testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
}

@test "joy ai rotate refuses when no delegation entry exists" {
    joy init --name "Rotate Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"

    run joy ai rotate testai --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"No delegation"* ]]
    [[ "$output" == *"joy auth token add"* ]]
}

@test "joy ai rotate rejects non-AI member" {
    joy init --name "Rotate Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add dev@example.com --passphrase "$TEST_PASSPHRASE"
    run joy ai rotate dev@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"not an AI member"* ]]
}

@test "joy ai rotate rejects wrong passphrase" {
    joy init --name "Rotate Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add testai --passphrase "$TEST_PASSPHRASE"
    joy auth token add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    run joy ai rotate testai --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
    [[ "$output" == *"incorrect passphrase"* ]]
}

@test "project set acronym is no-op when no delegation directory exists" {
    joy init --name "Rename Test" --acronym OLDACR
    joy auth init --passphrase "$TEST_PASSPHRASE"
    [ ! -d "$XDG_STATE_HOME/joy/delegations/OLDACR" ]

    run joy project set acronym NEWACR
    [ "$status" -eq 0 ]
    [ ! -d "$XDG_STATE_HOME/joy/delegations/OLDACR" ]
    [ ! -d "$XDG_STATE_HOME/joy/delegations/NEWACR" ]
}

@test "joy auth init displays recovery key once (ADR-039)" {
    joy init --name "Recovery Test" --acronym RT
    run joy auth init --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"RECOVERY KEY"* ]]
    [[ "$output" == *"joy_r_"* ]]

    members_grep -q "seed_wrap:"
    members_grep -q "seed_wrap_recovery:"
}

@test "joy auth recover --recovery-key resets passphrase preserving keypair (ADR-039)" {
    joy init --name "Recovery Test" --acronym RT
    OUT=$(joy auth init --passphrase "$TEST_PASSPHRASE")
    REC=$(echo "$OUT" | sed -n 's/^.*\(joy_r_[0-9a-f]\{64\}\).*$/\1/p' | head -1)
    [ -n "$REC" ]

    OLD_PUB=$(members_grep "verify_key:" | head -1 | awk '{print $NF}')

    run joy auth recover --recovery-key \
        --recovery "$REC" \
        --new-passphrase "kilo lima mike november oscar papa"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Recovery successful"* ]]

    NEW_PUB=$(members_grep "verify_key:" | head -1 | awk '{print $NF}')
    [ "$OLD_PUB" = "$NEW_PUB" ]

    run joy auth --passphrase "kilo lima mike november oscar papa"
    [ "$status" -eq 0 ]
    joy deauth
    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
}

@test "joy auth recover --regenerate-key rotates recovery wrap (ADR-039)" {
    joy init --name "Recovery Test" --acronym RT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    OLD_REC_WRAP=$(members_grep "seed_wrap_recovery:" | awk '{print $NF}')
    OLD_PASS_WRAP=$(members_grep "seed_wrap:" | awk '{print $NF}')

    run joy auth recover --regenerate-key --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Recovery key rotated"* ]]
    [[ "$output" == *"NEW RECOVERY KEY"* ]]

    NEW_REC_WRAP=$(members_grep "seed_wrap_recovery:" | awk '{print $NF}')
    NEW_PASS_WRAP=$(members_grep "seed_wrap:" | awk '{print $NF}')
    [ "$OLD_REC_WRAP" != "$NEW_REC_WRAP" ]
    [ "$OLD_PASS_WRAP" = "$NEW_PASS_WRAP" ]

    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
}

# Lazy-migration end to end is covered by the joy-core unit tests
# (`auth::seed::tests`): a bats fixture would have to recreate Argon2id
# parameters and the yaml byte layout.

@test "joy crypt status shows empty config on fresh project" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy crypt status
    [ "$status" -eq 0 ]
    [[ "$output" == *"zones registered:  0"* ]]
    [[ "$output" == *"items in any zone: 0"* ]]
    [[ "$output" == *"No encryption configured"* ]]
}

@test "joy crypt add encrypts the item file in place (ADR-040)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy add task "Sensitive item" >/dev/null

    ITEM_FILE=$(ls .joy/items/CT-*.yaml | head -1)
    ID=$(basename "$ITEM_FILE" | sed -E 's/^(CT-[0-9A-Fa-f]+(-[0-9A-Fa-f]+)?)-.*/\1/')

    head -c 8 "$ITEM_FILE" | grep -qv "JOYCRYPT"

    run joy crypt add "$ID" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Added"* ]]

    HEAD8=$(head -c 8 "$ITEM_FILE")
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy crypt status
    [ "$status" -eq 0 ]
    [[ "$output" == *"items in any zone: 1"* ]]
}

@test "joy crypt add encrypts a free file in place" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p data/customer-x
    echo "secret payload" > data/customer-x/notes.txt

    run joy crypt add "data/customer-x/" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]

    members_grep -q "data/customer-x/"

    HEAD8=$(head -c 8 data/customer-x/notes.txt)
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy crypt ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"data/customer-x/"* ]]
}

@test "joy crypt grant wraps the zone key for another member (X25519, JOY-0157-86)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    OTP=$(joy project member add bob@example.com --passphrase "$TEST_PASSPHRASE" \
        | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1)
    [ -n "$OTP" ]

    # Bob redeems the OTP so he has a verify_key registered for ECDH.
    joy auth --otp "$OTP" --user bob@example.com --passphrase "alpha bravo charlie delta echo foxtrot" \
        | grep -q "Authentication initialized"
    act_as_founder >/dev/null

    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    run joy crypt grant bob@example.com --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Granted"* ]]

    grep -q "default:" "$(member_file bob@example.com)"
    grep -q "default:" "$(member_file test@example.com)"

    run joy crypt zone ls
    [[ "$output" == *"default"* ]]
}

@test "joy crypt zone ls reports paths/items/members per zone" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"

    mkdir -p secret data/customer-x
    echo "a" > secret/a.txt
    echo "b" > data/customer-x/b.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy crypt add "data/customer-x/" --zone customer-x --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt zone ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"default"* ]]
    [[ "$output" == *"customer-x"* ]]
}

@test "joy crypt zone rm refuses non-empty zones" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"

    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt zone rm default
    [ "$status" -ne 0 ]
    [[ "$output" == *"not empty"* ]]
}

@test "joy crypt add --all encrypts every item under the zone" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy add task "Item one" >/dev/null
    joy add task "Item two" >/dev/null

    run joy crypt add --all --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"item(s) encrypted"* ]]

    run joy crypt status
    [[ "$output" == *"items in any zone: 2"* ]]

    for f in .joy/items/CT-*.yaml; do
        HEAD8=$(head -c 8 "$f")
        [ "$HEAD8" = "JOYCRYPT" ]
    done
}

@test "joy crypt rm --all decrypts every item back to plaintext" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy add task "Item one" >/dev/null

    joy crypt add --all --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt rm --all --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Decrypted"* ]]

    run joy crypt status
    [[ "$output" == *"items in any zone: 0"* ]]

    for f in .joy/items/CT-*.yaml; do
        HEAD8=$(head -c 8 "$f")
        [ "$HEAD8" != "JOYCRYPT" ]
    done
}

@test "joy crypt read decrypts a file to stdout (ADR-040)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "the secret payload" > secret/notes.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    HEAD8=$(head -c 8 secret/notes.txt)
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy crypt read secret/notes.txt --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"the secret payload"* ]]

    HEAD8=$(head -c 8 secret/notes.txt)
    [ "$HEAD8" = "JOYCRYPT" ]
}

@test "joy crypt write encrypts stdin into a marked file" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "initial" > secret/data.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    echo "updated payload" | joy crypt write secret/data.txt --passphrase "$TEST_PASSPHRASE"

    HEAD8=$(head -c 8 secret/data.txt)
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy crypt read secret/data.txt --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"updated payload"* ]]
}

@test "joy crypt unlock + lock roundtrip preserves content" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "binary file content" > secret/blob.bin
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt unlock secret/blob.bin --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    HEAD8=$(head -c 8 secret/blob.bin)
    [ "$HEAD8" != "JOYCRYPT" ]
    grep -q "binary file content" secret/blob.bin

    run joy crypt lock secret/blob.bin --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    HEAD8=$(head -c 8 secret/blob.bin)
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy crypt read secret/blob.bin --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"binary file content"* ]]
}

@test "joy crypt edit drives \$EDITOR on a temp file" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "before" > secret/notes.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    # Fake "editor" that appends a line. EDITOR receives the temp path as its
    # single argument; the inner quotes keep the inner shell from reading a
    # Windows path's backslashes.
    EDITOR="sh -c 'echo after >> \"\$1\"' --" \
        joy crypt edit secret/notes.txt --passphrase "$TEST_PASSPHRASE"

    HEAD8=$(head -c 8 secret/notes.txt)
    [ "$HEAD8" = "JOYCRYPT" ]
    run joy crypt read secret/notes.txt --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"before"* ]]
    [[ "$output" == *"after"* ]]
}

@test "joy crypt read on encrypted item without passphrase fails with no-access (ADR-040)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    # Reading with a wrong passphrase must fail at the auth step, not with a
    # crypto-internal error.
    run joy crypt read secret/file.txt --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
}

@test "joy show on encrypted item works with passphrase (ADR-040)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy add task "Sensitive item" >/dev/null
    ITEM_FILE=$(ls .joy/items/CT-*.yaml | head -1)
    ID=$(basename "$ITEM_FILE" | sed -E 's/^(CT-[0-9A-Fa-f]+(-[0-9A-Fa-f]+)?)-.*/\1/')

    joy crypt add "$ID" --passphrase "$TEST_PASSPHRASE" >/dev/null

    HEAD8=$(head -c 8 "$ITEM_FILE")
    [ "$HEAD8" = "JOYCRYPT" ]

    run joy show "$ID" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Sensitive item"* ]]
}

@test "joy auth re-locks files left unlocked (ADR-040)" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"
    mkdir -p secret
    echo "important" > secret/leak.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    joy crypt unlock secret/leak.txt --passphrase "$TEST_PASSPHRASE" >/dev/null
    HEAD8=$(head -c 8 secret/leak.txt)
    [ "$HEAD8" != "JOYCRYPT" ]

    joy deauth
    run joy auth --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Re-locked"* ]]

    HEAD8=$(head -c 8 secret/leak.txt)
    [ "$HEAD8" = "JOYCRYPT" ]
}

@test "joy crypt revoke removes a member's wrap" {
    joy init --name "Crypt Test" --acronym CT
    joy auth init --passphrase "$TEST_PASSPHRASE"

    # Self-grant via the auto-create path: `joy crypt add` writes the acting
    # member's own crypt_wraps entry.
    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    members_grep -q "crypt_wraps:"

    run joy crypt revoke test@example.com
    [ "$status" -eq 0 ]
    [[ "$output" == *"Revoked"* ]]
    ! grep -q "crypt_wraps:" "$(member_file test@example.com)"
}

@test "every delegation token embeds the delegation private key (crypt scope)" {
    joy init --name "AI Crypt Test" --acronym AC
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    # Auth and chat crypto always travel together, so the delegation private key
    # is always embedded.
    TOKEN=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" \
        | grep -o 'joy_t_[A-Za-z0-9+/=]*' | head -1)
    [ -n "$TOKEN" ]
    DECODED=$(echo "$TOKEN" | sed 's/^joy_t_//' | base64 -d 2>/dev/null || true)
    [[ "$DECODED" == *"delegation_private_key"* ]]
    [[ "$DECODED" == *'"crypt"'* ]]
}

@test "token redemption produces a 76-byte JOY_SESSION payload" {
    joy init --name "AI Crypt Test" --acronym AC
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    TOKEN=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" \
        | grep -o 'joy_t_[A-Za-z0-9+/=]*' | head -1)
    OUTPUT=$(joy auth --token "$TOKEN")
    # sid + ephemeral private key + delegation private key
    PAYLOAD=$(echo "$OUTPUT" | grep -o 'joy_s_[A-Za-z0-9+/=]*' | head -1 | sed 's/^joy_s_//')
    DECODED_LEN=$(echo "$PAYLOAD" | base64 -d 2>/dev/null | wc -c | tr -d '[:space:]')
    [ "$DECODED_LEN" = "76" ]
}

@test "joy crypt grant for AI writes zone-major delegation wraps" {
    joy init --name "AI Crypt Test" --acronym AC
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    joy auth token add claude --passphrase "$TEST_PASSPHRASE" >/dev/null

    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt grant claude --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Granted claude"* ]]

    members_grep -q "delegations:"
    members_grep -A 6 "delegations:" | grep -q "claude:"
    members_grep -A 6 "claude:" | grep -q "test@example.com:"
}

@test "joy crypt revoke for AI removes the entire delegations.<ai> map" {
    joy init --name "AI Crypt Test" --acronym AC
    joy auth init --passphrase "$TEST_PASSPHRASE"
    joy project member add claude --passphrase "$TEST_PASSPHRASE"
    joy auth token add claude --passphrase "$TEST_PASSPHRASE" >/dev/null
    mkdir -p secret
    echo "x" > secret/file.txt
    joy crypt add "secret/" --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy crypt grant claude --passphrase "$TEST_PASSPHRASE" >/dev/null

    run joy crypt revoke claude
    [ "$status" -eq 0 ]
    [[ "$output" == *"Revoked"* ]]

    ! grep -A 6 "default:" .joy/project.yaml | grep -q "claude:"
}

# Covered by Rust unit tests, since a portable shell reproduction is brittle:
# session.expires = min(session_ttl, token.expires) (joy-core/auth/session.rs),
# and the AI-side decrypt round-trip (JOY_SESSION carries the delegation private
# key, ensure_zone_keys unwraps a granted zone).

@test "the retired platform-key surface is refused" {
    setup_human_auth

    run joy project platform-key
    [ "$status" -ne 0 ]
    [[ "$output" == *"unrecognized subcommand"* ]]

    run joy crypt grant chats platform
    [ "$status" -ne 0 ]
}

@test "issuing a delegation token registers the AI member's identity key" {
    setup_human_auth
    joy project member add testai --passphrase "$TEST_PASSPHRASE"

    joy auth token add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    run -0 cat "$(member_file testai)"
    [[ "$output" == *"verify_key:"* ]]
    local first
    first=$(printf '%s' "$output" | sed -n 's/.*verify_key: \([0-9a-f]*\).*/\1/p')
    [ -n "$first" ]

    # A second token rides the SAME identity: re-keying would silently
    # invalidate every token already out there.
    joy auth token add testai --passphrase "$TEST_PASSPHRASE" >/dev/null
    run -0 cat "$(member_file testai)"
    [[ "$output" == *"$first"* ]]
}
