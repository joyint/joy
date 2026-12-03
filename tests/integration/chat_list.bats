#!/usr/bin/env bats
# joy chat list/show reads the git-native chats on refs/joy/chats
# (JOY-01F3, ADR JAPP-00DC-FC).

load setup

@test "joy chat list and show render a chat" {
    joy init --name "Chat Test" 2>/dev/null
    # chats are ALWAYS sealed (JOY-021D-F4): no identity, no chat, and
    # every verb needs the passphrase to open what it reads or writes
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy chat list --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"No chats."* ]]

    # no General chat is conjured any more (JOY-02F0-CE): a team chat
    # exists only once someone creates one
    run joy chat send general "moin" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -ne 0 ]
    run joy chat list --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"No chats."* ]]

    # chats live on refs/joy/chats now, not a working-tree file: create one
    # through the CLI (which writes the ref) and read it back
    run joy chat new Lounge --team --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Created"*"CHAT-0001"*"Lounge"* ]]
    run joy chat send Lounge "moin" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat send 1 "hi Horst" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]

    run joy chat list --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"CHAT-0001"* ]]
    [[ "$output" == *"Lounge"* ]]

    run joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"moin"* ]]
    [[ "$output" == *"hi Horst"* ]]
}

# bats test_tags=smoke
@test "joy chat send/leave/delete lifecycle from the terminal" {
    joy init --name "Chat Life" 2>/dev/null
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy chat new Team --team --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat send Team "moin team" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat show Team --passphrase "$TEST_PASSPHRASE"
    [[ "$output" == *"moin team"* ]]

    # a team chat is renamed, left and deleted like any chat; for-all
    # freezes it AND marks the deleter; as the only human that completes
    # the set, the file is collected and nothing takes its place
    run joy chat rename Team Lounge --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat leave Lounge --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat delete Lounge --for-all --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [[ "$output" != *"moin team"* ]]
}

@test "chat verbs sync refs/joy/chats over a shared origin (JOY-0227-5E)" {
    # two clones of one bare origin: A sends, B reads it without any manual
    # ref plumbing, B replies, A sees both (round-trip, ADR JAPP-00DC-FC)
    ORIGIN="$BATS_TEST_TMPDIR/origin.git"
    A="$BATS_TEST_TMPDIR/a"
    B="$BATS_TEST_TMPDIR/b"
    git init -q --bare "$ORIGIN"

    mkdir -p "$A" && cd "$A"
    git init -q .
    git config user.email "a@example.com"
    git config user.name "A"
    git remote add origin "$ORIGIN"
    run joy init --name "Sync Test"
    [ "$status" -eq 0 ]
    # sealed chats need an identity on BOTH clones (JOY-021D-F4); the
    # project owner registers B as a member up front
    joy auth init --passphrase "$TEST_PASSPHRASE"
    OTP=$(joy project member add b@example.com --passphrase "$TEST_PASSPHRASE" \
        | grep -oE '[A-Z0-9]{4}-[A-Z0-9]{4}-[A-Z0-9]{4}' | head -1)
    [ -n "$OTP" ]
    git add -A && git commit -qm "seed [no-item]"
    git push -q origin HEAD

    git clone -q "$ORIGIN" "$B"
    cd "$B"
    git config user.email "b@example.com"
    git config user.name "B"
    # B redeems the invitation instead of minting a fresh identity, and
    # publishes the registered key so A can wrap for B
    joy auth --otp "$OTP" --passphrase "$TEST_PASSPHRASE"
    git add -A && git commit -qm "register b [no-item]" && git push -q origin HEAD

    # sealing wraps for the keys on record at SEND time: A picks up B's
    # key first, then sends
    cd "$A"
    git pull -q --rebase origin main 2>/dev/null || git pull -q --rebase origin master
    run joy chat new Lounge --team --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat send Lounge "moin from A" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    # the send pushed the chats ref itself
    git -C "$ORIGIN" show-ref | grep -q "refs/joy/chats"

    cd "$B"
    # a plain clone carries no custom refs; the read fetches + adopts
    run joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"moin from A"* ]]

    run joy chat send Lounge "reply from B" --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]

    cd "$A"
    run joy chat show Lounge --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"moin from A"* ]]
    [[ "$output" == *"reply from B"* ]]
}

@test "joy chat ls shows LAST@ME/UNREAD and --mine filters to my mentions (JOY-0225/0226)" {
    PP="correct horse battery staple extra words"
    run joy init --name "Mention Test"
    [ "$status" -eq 0 ]
    # my identity for the mention matching; sealed chats need the
    # passphrase on every verb from here on
    joy auth init --passphrase "$PP"

    run joy chat new Lounge --team --passphrase "$PP"
    [ "$status" -eq 0 ]
    run joy chat send Lounge "moin ohne mention" --passphrase "$PP"
    [ "$status" -eq 0 ]
    run joy chat send Lounge "hey @test@example.com schau mal" --passphrase "$PP"
    [ "$status" -eq 0 ]

    # ls is the verb now; list stays as a quiet alias
    run joy chat ls --passphrase "$PP"
    [ "$status" -eq 0 ]
    [[ "$output" == *"LAST@ME"* ]]
    [[ "$output" == *"UNREAD"* ]]
    [[ "$output" == *"Lounge"* ]]
    run joy chat list --passphrase "$PP"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Lounge"* ]]

    # --mine: Lounge qualifies (a mention at me exists); a mention-free
    # chat would be filtered out
    run joy chat ls --mine --passphrase "$PP"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Lounge"* ]]

    # showing is reading (JOY-0273-7C): it clears the unread count
    run joy chat show Lounge --passphrase "$PP"
    [ "$status" -eq 0 ]
    run joy chat ls --mine --passphrase "$PP"
    [ "$status" -eq 0 ]
}

@test "joy chat new starts a personal chat, --team one for the whole project" {
    joy init --name "Chat Kinds" 2>/dev/null
    joy auth init --passphrase "$TEST_PASSPHRASE"
    run joy chat new Notes --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat info Notes --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"1 participant(s)"* ]]

    run joy chat new Everyone --team --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    run joy chat list --passphrase "$TEST_PASSPHRASE"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Notes"* ]]
    [[ "$output" == *"Everyone"* ]]
}
