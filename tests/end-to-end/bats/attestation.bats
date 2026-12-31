#!/usr/bin/env bats

load setup

FOUNDER_PASSPHRASE="correct horse battery staple extra words"
ALICE_PASSPHRASE="alpha bravo charlie delta echo foxtrot"
BOB_PASSPHRASE="golf hotel india juliett kilo lima"
CAROL_PASSPHRASE="mike november oscar papa quebec romeo"
EVE_PASSPHRASE="echo foxtrot golf hotel india juliett"

# Extract the OTP code from 'joy project member add' output: a line like
# "One-time password: XXX-XXX-XXX".
extract_otp() {
    echo "$1" | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1
}

setup_founder() {
    joy init --name "Attestation Test" --acronym AT
    joy auth init --passphrase "$FOUNDER_PASSPHRASE"
}

# Add a new member and capture the emitted OTP in MEMBER_OTP. Args: $1 = member
# email, $2 = capabilities (optional, default: all)
add_member_capture_otp() {
    local email="$1"
    local caps="${2:-}"
    local out
    if [ -n "$caps" ]; then
        out=$(joy project member add "$email" --capabilities "$caps" --passphrase "$FOUNDER_PASSPHRASE")
    else
        out=$(joy project member add "$email" --passphrase "$FOUNDER_PASSPHRASE")
    fi
    MEMBER_OTP=$(extract_otp "$out")
}

# Act as `email` from here on: name this repository's git config as them AND
# authenticate as them, opening their session. `resolve_identity` reads `git
# config user.email`, so a bare `joy` command after this acts as `email`.
become_member() {
    local email="$1"
    local passphrase="$2"
    git config user.email "$email"
    joy auth --user "$email" --passphrase "$passphrase"
}

# An invited member's first act: redeem the invitation (sets their passphrase,
# enrols them), then name them in this repository's git config so the bare
# commands that follow act as them. The OTP proves the invitation; `--user` is
# the address the invitee types.
enroll_member() {
    local email="$1"
    local passphrase="$2"
    local otp="${3:-$MEMBER_OTP}"
    joy auth --otp "$otp" --user "$email" --passphrase "$passphrase"
    git config user.email "$email"
}

@test "the founder has no origin after joy init + auth init" {
    setup_founder
    # The founder is the one person nobody invited.
    run members_grep -c "^origin:"
    [ "$output" = "0" ]
    members_grep -q "verify_key:"
    members_grep -q "kdf_nonce:"
}

@test "member add emits OTP and writes an origin signed by the founder" {
    setup_founder
    run joy project member add alice@example.com --passphrase "$FOUNDER_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"One-time password:"* ]]
    local otp
    otp=$(extract_otp "$output")
    [ -n "$otp" ]

    local file
    file="$(member_file alice@example.com)"
    grep -q "^origin:" "$file"
    grep -q "  attester: test@example.com" "$file"
    grep -q "  signature: " "$file"
    members_grep -q "enrollment_verifier:"
    [ "$(members_grep -c '^    verify_key:')" = "1" ]
}

@test "member add without manage-member passphrase fails" {
    setup_founder
    run joy project member add alice@example.com --passphrase "wrong wrong wrong wrong wrong wrong"
    [ "$status" -ne 0 ]
    [[ "$output" == *"passphrase"* ]]
}

@test "otp redemption sets the passphrase and leaves the invitation as it was signed" {
    setup_founder
    add_member_capture_otp alice@example.com
    [ -n "$MEMBER_OTP" ]

    local signed
    signed=$(grep "  signature: " "$(member_file alice@example.com)")

    run joy auth --otp "$MEMBER_OTP" --user alice@example.com --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" != *"founder"* ]]

    # Alice's own copy of the invitation is cleared; her origin keeps the hash
    # it was signed over.
    run members_grep -E "^    enrollment_verifier:"
    [ "$status" -ne 0 ]
    [ "$(members_grep -cE '^    verify_key:')" = "2" ]

    [ "$(grep "  signature: " "$(member_file alice@example.com)")" = "$signed" ]
    ! grep -q "^origin:" "$(member_file test@example.com)"
}

@test "otp redemption finds its member behind a forge alias address" {
    # The redeemer's clone carries GitHub's privacy alias, not the invited
    # address. The OTP is the identity proof during enrolment, so the INVITED
    # slot enrolls anyway and no member appears under the alias.
    setup_founder
    add_member_capture_otp alice@example.com
    [ -n "$MEMBER_OTP" ]

    run joy auth --otp "$MEMBER_OTP" --user "12345+alice@users.noreply.github.com" \
        --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]

    run members_grep -E "^    enrollment_verifier:"
    [ "$status" -ne 0 ]
    [ "$(members_grep -cE '^    verify_key:')" = "2" ]
    ! members_grep -q "users.noreply.github.com"
}

@test "subsequent adds do not re-attest the founder" {
    setup_founder
    add_member_capture_otp alice@example.com
    enroll_member alice@example.com "$ALICE_PASSPHRASE"

    local before_sig
    before_sig=$(members_grep -A10 "test@example.com:" | grep "signature:" | head -1)

    become_member test@example.com "$FOUNDER_PASSPHRASE"   # go back to manage
    add_member_capture_otp bob@example.com
    enroll_member bob@example.com "$BOB_PASSPHRASE"

    local after_sig
    after_sig=$(members_grep -A10 "test@example.com:" | grep "signature:" | head -1)
    [ "$before_sig" = "$after_sig" ]
}

@test "self-remove blocked and error lists manage members" {
    setup_founder
    # Alice must have `manage` to trigger the self-remove guard at all; the
    # member-add default excludes manage/delete, so grant explicitly.
    add_member_capture_otp alice@example.com all
    enroll_member alice@example.com "$ALICE_PASSPHRASE"

    run joy project member rm alice@example.com --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"Cannot remove yourself"* ]] || [[ "$output" == *"another manage"* ]]
    [[ "$output" == *"test@example.com"* ]]
}

@test "manage remove inherits attested members" {
    setup_founder
    # Alice and Bob both need `manage`: alice to add carol, bob to remove alice.
    # Carol stays on defaults; the grep uses -A20 so it still finds her attester
    # line past her capability block.
    add_member_capture_otp alice@example.com all
    enroll_member alice@example.com "$ALICE_PASSPHRASE"

    MEMBER_OTP=$(joy project member add carol@example.com --passphrase "$ALICE_PASSPHRASE" \
        | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1)
    enroll_member carol@example.com "$CAROL_PASSPHRASE"
    grep -q "  attester: alice@example.com" "$(member_file carol@example.com)"

    become_member test@example.com "$FOUNDER_PASSPHRASE"
    MEMBER_OTP=$(joy project member add bob@example.com --capabilities all --passphrase "$FOUNDER_PASSPHRASE" \
        | sed -n 's/^[[:space:]]*One-time password:[[:space:]]*\([A-Za-z0-9-]*\).*$/\1/p' | head -1)
    enroll_member bob@example.com "$BOB_PASSPHRASE"

    # Bob removes alice. Alice attested carol, so carol must be re-attested by
    # bob as part of the removal.
    run joy project member rm alice@example.com --passphrase "$BOB_PASSPHRASE"
    [ "$status" -eq 0 ]

    [ -z "$(member_file alice@example.com)" ]
    grep -q "  attester: bob@example.com" "$(member_file carol@example.com)"
}

@test "manually injected member fails joy auth with clear error" {
    setup_founder
    # Add a legitimate second member so the attestation-required invariant
    # (fires once two verify_keys exist) applies to every member.
    add_member_capture_otp alice@example.com
    enroll_member alice@example.com "$ALICE_PASSPHRASE"

    # Simulate an edit by hand: a member file for eve and her id in the list,
    # without going through 'joy project member add'.
    printf 'type: person\nidentity:\n  eve@attacker.com: {}\ncapabilities: all\nupdated: 2026-01-01T00:00:00Z\n' \
        > .joy/members/m-eveeveevee.yaml
    awk '/^members:/ { print; print "- m-eveeveevee"; next } { print }' \
        .joy/project.yaml > .joy/project.yaml.tmp \
        && mv .joy/project.yaml.tmp .joy/project.yaml

    # Eve names herself (the project now lists her) and bootstraps her auth: joy
    # auth init sets her verify_key, then she authenticates. joy auth rejects
    # her because nobody invited her and she is not the founder.
    joy auth init --user eve@attacker.com --passphrase "$EVE_PASSPHRASE"
    run joy auth --user eve@attacker.com --passphrase "$EVE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"was not invited by anyone"* ]]
    [[ "$output" == *"re-add"* ]]
}

@test "a tampered origin signature fails joy auth" {
    setup_founder
    add_member_capture_otp alice@example.com
    enroll_member alice@example.com "$ALICE_PASSPHRASE"

    # Flip one hex character in the signature of alice's origin (perl for a
    # portable in-place edit).
    perl -i -pe 'BEGIN {$done=0} if (!$done && /^\s+signature:\s*([0-9a-f])/) { $c = $1 eq "0" ? "1" : "0"; s/signature:\s*[0-9a-f]/signature: $c/; $done=1 }' "$(member_file alice@example.com)"

    run joy auth --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"does not verify"* ]]
}

@test "an invited member cannot skip the OTP via joy auth init" {
    setup_founder
    add_member_capture_otp alice@example.com
    [ -n "$MEMBER_OTP" ]

    # Setting up a fresh identity instead of redeeming would leave alice with a
    # self-chosen verify_key. The attestation signs e-mail, capabilities and the
    # enrollment verifier but NOT the key, so nothing downstream would notice.
    run joy auth init --user alice@example.com --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -ne 0 ]
    [[ "$output" == *"one-time password is required"* ]]
    [ "$(members_grep -cE '^    verify_key:')" = "1" ]

    run joy auth --otp "$MEMBER_OTP" --user alice@example.com --passphrase "$ALICE_PASSPHRASE"
    [ "$status" -eq 0 ]
    [ "$(members_grep -cE '^    verify_key:')" = "2" ]
}
