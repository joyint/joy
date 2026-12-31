#!/usr/bin/env bats
# End-to-end tests for the human-member Crypt journey: init, auth, add, encrypt,
# ls/show, edit, comment, status, grant a second member, revoke, locked-row
# rendering. Every read/write command must unlock zone keys via load_context().

load setup

PASS_BOB="alpha bravo charlie delta echo"
PASS_ALICE="november oscar papa quebec romeo"

setup_bob_with_crypt() {
    git config user.email "bob@example.com"
    joy init --acronym CT --name "Crypt Journey Test" >/dev/null
    joy auth init --passphrase "$PASS_BOB" >/dev/null
}

@test "crypt journey: edit on an encrypted item with JOY_PASSPHRASE" {
    setup_bob_with_crypt
    joy add task "secret task" --effort 2 >/dev/null
    joy crypt add CT-0001 --passphrase "$PASS_BOB" >/dev/null

    JOY_PASSPHRASE="$PASS_BOB" run joy edit CT-0001 --description "updated body"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Updated"* ]]

    JOY_PASSPHRASE="$PASS_BOB" run joy show CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"updated body"* ]]
}

@test "crypt journey: comment + status + close on encrypted item" {
    setup_bob_with_crypt
    joy add task "another secret" >/dev/null
    joy crypt add CT-0001 --passphrase "$PASS_BOB" >/dev/null

    JOY_PASSPHRASE="$PASS_BOB" run joy comment CT-0001 "secret note"
    [ "$status" -eq 0 ]

    JOY_PASSPHRASE="$PASS_BOB" run joy start CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"in-progress"* ]]

    JOY_PASSPHRASE="$PASS_BOB" run joy close CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"closed"* ]]

    JOY_PASSPHRASE="$PASS_BOB" run joy show CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"secret note"* ]]
    [[ "$output" == *"don"* ]]
}

@test "crypt journey: log strips item content but keeps structural events" {
    setup_bob_with_crypt
    joy add task "content that must not leak" >/dev/null
    joy crypt add CT-0001 --passphrase "$PASS_BOB" >/dev/null
    JOY_PASSPHRASE="$PASS_BOB" joy comment CT-0001 "private note that must not leak" >/dev/null
    JOY_PASSPHRASE="$PASS_BOB" joy start CT-0001 >/dev/null

    run grep -rF "content that must not leak" .joy/logs
    [ "$status" -ne 0 ]
    run grep -rF "private note that must not leak" .joy/logs
    [ "$status" -ne 0 ]

    run log_grep -E "CT-0001.* item.created"
    [ "$status" -eq 0 ]
    run log_grep -E "CT-0001.* comment.added"
    [ "$status" -eq 0 ]
    run log_grep -F "new -> in-progress"
    [ "$status" -eq 0 ]
}

@test "crypt journey: second member sees locked rows until granted" {
    setup_bob_with_crypt
    joy add task "shared secret" >/dev/null
    joy crypt add CT-0001 --passphrase "$PASS_BOB" >/dev/null

    # Bob (still the member acting here) registers Alice, capturing her
    # invitation OTP; Alice then redeems it herself, which enrols her. Naming
    # her in this repository's git config is what makes the bare commands below
    # act as her.
    ALICE_OTP=$(joy project member add alice@example.com --passphrase "$PASS_BOB" | extract_otp)
    joy auth --otp "$ALICE_OTP" --user alice@example.com --passphrase "$PASS_ALICE" >/dev/null
    git config user.email alice@example.com

    # Alice has no zone access yet. ls must list the locked row, not error.
    run joy ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"CT-0001"* ]]
    [[ "$output" == *"encrypted, no access"* ]]
    [[ "$output" == *"default"* ]]

    run joy show CT-0001
    [ "$status" -ne 0 ]

    # Bob grants Alice. `act_as` names Bob in git config and authenticates him,
    # which is what makes this device act as him.
    act_as bob@example.com "$PASS_BOB" >/dev/null
    joy crypt grant alice@example.com --passphrase "$PASS_BOB" >/dev/null

    act_as alice@example.com "$PASS_ALICE" >/dev/null

    JOY_PASSPHRASE="$PASS_ALICE" run joy show CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"shared secret"* ]]

    JOY_PASSPHRASE="$PASS_ALICE" run joy edit CT-0001 --description "alice was here"
    [ "$status" -eq 0 ]
    JOY_PASSPHRASE="$PASS_ALICE" run joy show CT-0001
    [[ "$output" == *"alice was here"* ]]
}

@test "crypt journey: plaintext-only project never prompts" {
    git config user.email "bob@example.com"
    joy init --acronym CT --name "Plain Project" >/dev/null
    joy auth init --passphrase "$PASS_BOB" >/dev/null
    joy add task "plain item" >/dev/null

    # No JOY_PASSPHRASE, no --passphrase, no terminal: must still succeed
    # because the pre-check skips the prompt.
    run joy edit CT-0001 --description "plain update"
    [ "$status" -eq 0 ]
    run joy comment CT-0001 "plain note"
    [ "$status" -eq 0 ]
    run joy show CT-0001
    [ "$status" -eq 0 ]
    [[ "$output" == *"plain update"* ]]
    [[ "$output" == *"plain note"* ]]
}

@test "crypt journey: add --all and rm --all stop on an unreadable item file (CLI-13)" {
    setup_bob_with_crypt
    joy add task "readable" >/dev/null
    joy add task "broken" >/dev/null
    broken=$(ls .joy/items/CT-0002-*.yaml)
    printf 'id: [unclosed\n' > "$broken"

    run joy crypt add --all --passphrase "$PASS_BOB"
    [ "$status" -ne 0 ]
    [[ "$output" == *"CT-0002"* ]]
    [[ "$output" != *"0 item(s) encrypted"* ]]

    run joy crypt rm --all --passphrase "$PASS_BOB"
    [ "$status" -ne 0 ]
    [[ "$output" == *"CT-0002"* ]]
}
