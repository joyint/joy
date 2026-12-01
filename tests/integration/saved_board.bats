#!/usr/bin/env bats
# Saved boards in .joy/config/boards: add, ls, show, edit, rm, share,
# unshare, --pin and who may do what (JOY-02E8-AC).

load setup

@test "joy board add creates one file under .joy/config/boards" {
    setup_human_auth
    run joy board add "By tag" --group tag --groups ui,api
    [ "$status" -eq 0 ]
    [[ "$output" == *"TP-BD-01-"* ]]
    ls .joy/config/boards/TP-BD-01-*-by-tag.yaml
    run grep -c '@' .joy/config/boards/TP-BD-01-*-by-tag.yaml
    [ "$output" = "0" ]
}

@test "joy board add needs a group and refuses the name of a fixed board as its title" {
    setup_human_auth
    run joy board add "No group"
    [ "$status" -ne 0 ]
    run joy board add kanban --group tag
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board add "Bad" --group status --groups open,done
    [ "$status" -ne 0 ]
}

@test "joy board ls lists fixed boards first and the ID first" {
    setup_human_auth
    joy board add "Mine" --group priority
    run joy board ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"kanban"*"fixed"* ]]
    [[ "$output" == *"TP-BD-01-"*"Mine"*"priority"*"own"* ]]
}

@test "joy board ls --json emits fixed and saved boards" {
    setup_human_auth
    joy board add "Mine" --group tag
    run joy board ls --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.version == 1 and .data.total == 6' >/dev/null
    echo "$output" | jq -e '[.data.boards[0:5][] | select(.id == null and .whose == "fixed") | .title] == ["decisions","ideas","jobs","kanban","roadmap"]' >/dev/null
    echo "$output" | jq -e '.data.boards[5] | (.title == "Mine" and .whose == "own" and .members == 1)' >/dev/null
}

@test "joy board show draws a saved board by ID and by title" {
    setup_human_auth
    joy add task "Tagged" --tags ui
    joy board add "By tag" --group tag --groups ui,api
    ID=$(board_id "By tag")
    run joy board show "$ID" --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e ".data.id == \"$ID\" and .data.board == \"By tag\" and .data.group == \"tag\"" >/dev/null
    echo "$output" | jq -e '[.data.groups[].value] == ["ui","api"]' >/dev/null
    echo "$output" | jq -e '.data.groups[0].count == 1' >/dev/null
    run joy board show "by tag" --json
    [ "$status" -eq 0 ]
}

@test "a title that fits several boards is ambiguous and names their IDs" {
    setup_human_auth
    joy board add "Sprint" --group tag
    joy board add "Sprint" --group type
    run joy board show Sprint
    [ "$status" -ne 0 ]
    [[ "$output" == *"TP-BD-01-"* && "$output" == *"TP-BD-02-"* ]]
    [[ "$output" == *"ambiguous board"* ]]
}

@test "an unknown board says board not found" {
    setup_human_auth
    run joy board show nothing-here
    [ "$status" -ne 0 ]
    [[ "$output" == *"board not found: nothing-here"* ]]
}

@test "edit --pin writes the filter into the board, show takes it for the call" {
    setup_human_auth
    joy add task "Open one"
    joy add task "New one"
    joy approve "$(joy ls 2>/dev/null | grep 'Open one' | awk '{print $1}')" >/dev/null
    joy board add "By priority" --group priority
    ID=$(board_id "By priority")
    run joy board show "$ID" -s open --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
    run grep -c "status" .joy/config/boards/*.yaml
    [ "$output" = "0" ]
    run joy board show "$ID" -s open --pin
    [ "$status" -ne 0 ]
    run joy board edit "$ID" -s open --pin --json
    [ "$status" -eq 0 ]
    grep -q "status" .joy/config/boards/*.yaml
    run joy board show "$ID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "a fixed board cannot be pinned, edited, shared or removed" {
    setup_human_auth
    run joy board edit kanban -s open --pin
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board edit kanban --title x
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board share kanban test@example.com
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board rm kanban --force
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
}

@test "joy board edit changes the board and renames its file" {
    setup_human_auth
    joy board add "Old" --group tag
    ID=$(board_id "Old")
    run joy board edit "$ID" --title "New" --group type --list --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.title == "New" and .data.group == "type" and .data.list == true' >/dev/null
    ls .joy/config/boards/*-new.yaml
    [ ! -e .joy/config/boards/*-old.yaml ]
    run joy board edit "$ID"
    [[ "$output" == *"Nothing to change"* ]]
    run joy board edit "$ID" --tag ui
    [ "$status" -ne 0 ]
    [[ "$output" == *"--pin"* ]]
}

@test "joy board rm asks and --force skips the question" {
    setup_human_auth
    joy board add "Gone" --group tag
    ID=$(board_id "Gone")
    run bash -c "echo n | joy board rm $ID"
    [[ "$output" == *"Cancelled"* ]]
    [ -n "$(ls .joy/config/boards)" ]
    run joy board rm "$ID" --force --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.title == "Gone"' >/dev/null
    [ -z "$(ls .joy/config/boards 2>/dev/null)" ]
}

@test "a board is shared with people only, an AI member is refused" {
    setup_human_auth
    joy project member add helper --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy board add "Pair" --group tag
    ID=$(board_id "Pair")
    run joy board share "$ID" helper
    [ "$status" -ne 0 ]
    [[ "$output" == *"shared with people only"* ]]
    run joy board ls --json
    echo "$output" | jq -e '.data.boards[] | select(.title == "Pair") | .members == 1' >/dev/null
}

@test "share and unshare: members only, and the last member stays" {
    setup_human_auth
    joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" >/dev/null
    joy board add "Pair" --group tag
    ID=$(board_id "Pair")
    run joy board share "$ID" dev@example.com
    [ "$status" -eq 0 ]
    run joy board ls
    [[ "$output" == *"shared with 2"* ]]
    run joy board share "$ID" nobody@example.com
    [ "$status" -ne 0 ]
    run joy board unshare "$ID" dev@example.com
    [ "$status" -eq 0 ]
    run joy board unshare "$ID" "$FOUNDER_EMAIL"
    [ "$status" -ne 0 ]
    [[ "$output" == *"last member"* ]]
}

@test "a board of another member is not seen, everyone needs manage" {
    setup_human_auth
    DEV_OTP=$(joy project member add dev@example.com --capabilities "implement,create" --passphrase "$TEST_PASSPHRASE" | extract_otp)
    joy board add "Private" --group tag
    ID=$(board_id "Private")
    setup_member_auth dev@example.com "$DEV_PASSPHRASE"
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy board show "$ID"
    [ "$status" -ne 0 ]
    [[ "$output" == *"board not found"* ]]
    run joy board edit "$ID" --title x
    [ "$status" -ne 0 ]
    run joy board add "Mine too" --group tag --everyone
    [ "$status" -ne 0 ]
    [[ "$output" == *"manage"* ]]
    act_as_founder
    run joy board edit "$ID" --everyone
    [ "$status" -eq 0 ]
    act_as dev@example.com "$DEV_PASSPHRASE"
    run joy board show "$ID" --json
    [ "$status" -eq 0 ]
    # Read yes, write no: only the members change it.
    run joy board edit "$ID" --title x
    [ "$status" -ne 0 ]
    [[ "$output" == *"member of this board"* ]]
}

@test "joy and joy ls work in a project that has saved boards" {
    setup_human_auth
    joy board add "Mine" --group tag
    run joy ls
    [ "$status" -eq 0 ]
    run joy board
    [ "$status" -eq 0 ]
}

@test "a new board over status starts with every value, stored as the empty list" {
    setup_human_auth
    joy board add "By status" --group status
    ! grep -q "^values:" .joy/config/boards/*.yaml
}

@test "a new tag board starts with the first five tags in use, alphabetically" {
    setup_human_auth
    joy add task "T" --tags zeta,beta,ui,alpha,gamma,delta,eta
    joy board add "Tags" --group tag
    ID=$(board_id "Tags")
    run joy board show "$ID" --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].value] == ["alpha","beta","delta","eta","gamma"]' >/dev/null
}

@test "a new assignee board starts with the caller" {
    setup_human_auth
    joy add task "Mine"
    ITEM=$(joy ls 2>/dev/null | grep Mine | awk '{print $1}')
    joy assign "$ITEM" "$FOUNDER_EMAIL" >/dev/null
    joy board add "People" --group assignee
    ID=$(board_id "People")
    run joy board show "$ID" --json
    echo "$output" | jq -e --arg me "$FOUNDER_EMAIL" '.data.groups[0].value == $me' >/dev/null
}

@test "edit adds and removes one group, and --groups sets the order" {
    setup_human_auth
    joy board add "Tags" --group tag --groups ui,api
    ID=$(board_id "Tags")
    run joy board edit "$ID" --add-group docs --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups == ["ui","api","docs"]' >/dev/null
    run joy board edit "$ID" --rm-group ui --json
    echo "$output" | jq -e '.data.groups == ["api","docs"]' >/dev/null
    run joy board edit "$ID" --groups docs,api --json
    echo "$output" | jq -e '.data.groups == ["docs","api"]' >/dev/null
    run joy board edit "$ID" --rm-group nothing
    [ "$status" -ne 0 ]
    [[ "$output" == *"not a group"* ]]
    run joy board edit "$ID" --groups docs --add-group x
    [ "$status" -ne 0 ]
}

@test "a group that is no value of the group is refused with the list" {
    setup_human_auth
    joy board add "By status" --group status --groups open,review
    ID=$(board_id "By status")
    run joy board edit "$ID" --add-group done
    [ "$status" -ne 0 ]
    [[ "$output" == *"new, open, in-progress, review, closed, deferred"* ]]
    joy milestone add "First" >/dev/null
    joy board add "By ms" --group milestone
    ID=$(board_id "By ms")
    run joy board edit "$ID" --add-group TP-MS-09-ZZ
    [ "$status" -ne 0 ]
    [[ "$output" == *"TP-MS-01-"* ]]
}

@test "removing a group from a board that lists every value starts from that list" {
    setup_human_auth
    joy board add "By status" --group status
    ID=$(board_id "By status")
    run joy board edit "$ID" --rm-group deferred --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.groups == ["new","open","in-progress","review","closed"]' >/dev/null
}

@test "the roadmap lists milestones by date, undated ones last" {
    setup_human_auth
    joy milestone add "Later" --date 2026-12-01 >/dev/null
    joy milestone add "Undated" >/dev/null
    joy milestone add "Sooner" --date 2026-03-01 >/dev/null
    run joy board show roadmap --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '[.data.groups[].value] | length == 3' >/dev/null
    FIRST=$(echo "$output" | jq -r '.data.groups[0].value')
    run joy milestone show "$FIRST"
    [[ "$output" == *"Sooner"* ]]
}

@test "joy board show lists the groups with their counts and changes nothing" {
    setup_human_auth
    joy add task "One"
    joy board add "By status" --group status --groups new,open
    ID=$(board_id "By status")
    before=$(cat .joy/config/boards/*.yaml)
    run joy board show "$ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Groups:"* ]]
    [[ "$output" == *"NEW  1 open, 0 closed"* ]]
    [[ "$output" == *"OPEN  0 open, 0 closed"* ]]
    run joy board show "$ID" --json
    echo "$output" | jq -e '.data.id != null and .data.group == "status" and (.data.groups | map(.value) == ["new","open"]) and (.data.groups | map(.name) == ["NEW","OPEN"]) and .data.groups[0].open == 1' >/dev/null
    [ "$before" = "$(cat .joy/config/boards/*.yaml)" ]
    # --groups always takes a value
    run joy board edit "$ID" --groups
    [ "$status" -ne 0 ]
}

@test "a fixed board lists its groups in show and is not edited" {
    setup_human_auth
    run joy board show kanban
    [ "$status" -eq 0 ]
    [[ "$output" == *"DEFERRED  0 open, 0 closed"* ]]
    run joy board show kanban --json
    echo "$output" | jq -e '(.data | has("id") | not) and .data.board == "kanban" and (.data.groups | length == 6)' >/dev/null
    run joy board edit kanban --list
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
    run joy board edit kanban --groups new
    [ "$status" -ne 0 ]
    [[ "$output" == *"fixed board"* ]]
}

@test "--tiles and --list switch the layout, a board stores no tree" {
    setup_human_auth
    joy board add "Lay" --group tag --list
    ID=$(board_id "Lay")
    grep -q "^list: true" .joy/config/boards/*.yaml
    run joy board edit "$ID" --tiles --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.list == false' >/dev/null
    run joy board edit "$ID" --tiles --list
    [ "$status" -ne 0 ]
    run joy board edit "$ID" --tree
    [ "$status" -ne 0 ]
    run joy board add "Tr" --group tag --tree
    [ "$status" -ne 0 ]
    ! grep -q "tree" .joy/config/boards/*.yaml
}

@test "the old option names are gone" {
    setup_human_auth
    run joy board add "Old" --attribute tag
    [ "$status" -ne 0 ]
    run joy board add "Old" --group tag --direction below
    [ "$status" -ne 0 ]
    run joy board add "Old" --group tag --nesting flat
    [ "$status" -ne 0 ]
    run joy board add "Old" --group tag --values a
    [ "$status" -ne 0 ]
}

@test "a board file holds member IDs and never an address" {
    setup_human_auth
    joy add task "Mine"
    ITEM=$(joy ls 2>/dev/null | grep Mine | awk '{print $1}')
    joy assign "$ITEM" "$FOUNDER_EMAIL" >/dev/null
    joy board add "People" --group assignee --members "$FOUNDER_EMAIL"
    ! grep -q "@" .joy/config/boards/*.yaml
    grep -q "m-" .joy/config/boards/*.yaml
    ID=$(board_id "People")
    # Drawn with the keys the items carry: the item is found.
    run joy board show "$ID" --json
    echo "$output" | jq -e --arg me "$FOUNDER_EMAIL" '.data.groups[0].value == $me and .data.groups[0].count == 1' >/dev/null
    # An address given on input is translated, a stranger is refused.
    run joy board edit "$ID" --add-group "$FOUNDER_EMAIL"
    ! grep -q "@" .joy/config/boards/*.yaml
    run joy board edit "$ID" --add-group stranger@example.com
    [ "$status" -ne 0 ]
    joy board add "Pinned" --group status --members "$FOUNDER_EMAIL"
    ! grep -q "@" .joy/config/boards/*pinned*.yaml
    grep -q "assignee:" .joy/config/boards/*pinned*.yaml
    PID=$(board_id "Pinned")
    run joy board show "$PID" --json
    echo "$output" | jq -e '[.data.groups[].count] | add == 1' >/dev/null
}

@test "--unpin takes back exactly the named filter options" {
    setup_human_auth
    joy board add "Pins" --group priority --status open,review --tag ui
    ID=$(board_id "Pins")
    run joy board edit "$ID" --unpin --status open --json
    [ "$status" -eq 0 ]
    echo "$output" | jq -e '.data.filter.status == ["review"] and .data.filter.tag == "ui"' >/dev/null
    run joy board edit "$ID" --unpin --tag api
    [ "$status" -ne 0 ]
    [[ "$output" == *"api is not pinned"* ]]
    run joy board edit "$ID" --unpin
    [ "$status" -ne 0 ]
    [[ "$output" == *"--status review --tag ui"* ]]
    run joy board edit "$ID" --pin --unpin --tag ui
    [ "$status" -ne 0 ]
    run joy board edit "$ID" --unpin --status review --tag ui --json
    echo "$output" | jq -e '.data | has("filter") | not' >/dev/null
    run joy board edit "$ID" --unpin
    [[ "$output" == *"pins nothing"* ]]
}

@test "a project not brought over yet is refused with the update sentence" {
    cp -r "$BATS_TEST_DIRNAME/../fixtures/members/open/dot-joy" .joy
    git config user.email founder@example.com
    run joy board add "Mine" --group tag
    [ "$status" -ne 0 ]
    [[ "$output" == *"Saved boards needs an update of this project. Run joy update at a terminal."* ]]
    run joy board rm TST-BD-01-AA --force
    [ "$status" -ne 0 ]
    [[ "$output" == *"needs an update"* ]]
    run joy board share TST-BD-01-AA founder@example.com
    [ "$status" -ne 0 ]
    [[ "$output" == *"needs an update"* ]]
    run joy board edit TST-BD-01-AA --title x
    [ "$status" -ne 0 ]
    [[ "$output" == *"needs an update"* ]]
    # Reading the fixed boards keeps working.
    run joy board show kanban
    [ "$status" -eq 0 ]
    run joy board ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"kanban"* ]]
    run joy board show kanban --json
    [ "$status" -eq 0 ]
}

@test "switching a project to anonymous leaves the board files alone" {
    setup_human_auth
    joy add task "Mine"
    ITEM=$(joy ls 2>/dev/null | grep Mine | awk '{print $1}')
    joy assign "$ITEM" "$FOUNDER_EMAIL" >/dev/null
    joy board add "People" --group assignee --members "$FOUNDER_EMAIL"
    before=$(cat .joy/config/boards/*.yaml)
    JOY_PASSPHRASE="$TEST_PASSPHRASE" joy project set privacy anonymous >/dev/null
    [ "$before" = "$(cat .joy/config/boards/*.yaml)" ]
    run grep -rl "$FOUNDER_EMAIL" .joy
    [ -z "$output" ]
}

@test "--groups none on add means every value" {
    setup_human_auth
    joy add task "T" --tags a,b
    joy board add "All tags" --group tag --groups none
    ! grep -q "^groups:" .joy/config/boards/*.yaml
    run joy board add "Needs value" --group tag --groups
    [ "$status" -ne 0 ]
}

@test "--ls-groups is gone and --groups needs its value" {
    setup_human_auth
    joy board add "X" --group tag
    ID=$(board_id "X")
    run joy board edit "$ID" --ls-groups
    [ "$status" -ne 0 ]
    run joy board edit "$ID" --groups --list
    [ "$status" -ne 0 ]
}

@test "joy board show says when and by whom a saved board was made" {
    setup_human_auth
    joy board add "Mine" --group priority
    ID=$(joy board ls 2>/dev/null | grep "Mine" | awk '{print $1}')
    run joy board show "$ID"
    [ "$status" -eq 0 ]
    [[ "$output" == *"Created:"*"by"* ]]
}

@test "a board file from before says name: it is read as the title and saved with it" {
    setup_human_auth
    joy board add "Mine" --group tag
    FILE=$(ls .joy/config/boards/*.yaml)
    sed_inplace 's/^title:/name:/' "$FILE"
    grep -q "^name: Mine" "$FILE"
    run joy board ls --json
    echo "$output" | jq -e '.data.boards[5].title == "Mine"' >/dev/null
    ID=$(board_id Mine)
    joy board edit "$ID" --list
    grep -q "^title: Mine" .joy/config/boards/*.yaml
    ! grep -q "^name:" .joy/config/boards/*.yaml
}
