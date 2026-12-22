#!/usr/bin/env bats
# The event log per UTC day directory and writer, flushed into one file
# per day (JOY-02FF-73), through real git merges against the built joy:
# daily work on branches and in two checkouts, flushes on one or two
# lines, the old .log files converted the same everywhere, items, and
# the two conflict cases the design accepts, with what resolves them.

load setup

today() { date -u +%F; }

created_id() { sed -n 's/^Created \([A-Z0-9-]\+\) .*/\1/p'; }

commit_all() { git add -A && git commit -m "$1 [no-item]" --quiet; }

# A clone in $1 of this checkout, with the same identity, joy's merge
# driver registered by its first command.
clone_to() {
    # inside the test directory, kept out of this checkout's commits
    echo "/$(basename "$1")/" >> "$TEST_DIR/.git/info/exclude"
    git clone --quiet "$TEST_DIR" "$1"
    git -C "$1" config user.email "$FOUNDER_EMAIL"
    git -C "$1" config user.name "Test User"
    (cd "$1" && joy ls >/dev/null)
}

# Merge as a forge does, with git's own text merge and no joy driver.
merge_without_joy() {
    echo '* merge=text' > .git/info/attributes
    local code=0
    git merge --no-edit -q "$@" || code=$?
    rm -f .git/info/attributes
    return $code
}

writer_files() { ls .joy/logs/"$1"/*.yaml 2>/dev/null | wc -l | tr -d ' '; }

flush_files() { ls .joy/logs/"$1"-*.yaml 2>/dev/null | wc -l | tr -d ' '; }

@test "two branches on one day write two files and merge without a conflict" {
    joy init --name "Test" >/dev/null
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    A_ID=$(joy add task "From a" | created_id)
    commit_all a
    git checkout -q "$BRANCH"
    git checkout -q -b branch-b
    B_ID=$(joy add task "From b" | created_id)
    commit_all b

    run git merge --no-edit -q branch-a
    [ "$status" -eq 0 ]
    [ "$(writer_files "$(today)")" -eq 2 ]
    log_grep -q "$A_ID item.created"
    log_grep -q "$B_ID item.created"
    run joy log verify
    [ "$status" -eq 0 ]
}

@test "two checkouts of one branch write two files and pull without a conflict" {
    joy init --name "Test" >/dev/null
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)
    clone_to "$TEST_DIR/second"

    A_ID=$(joy add task "Here" | created_id)
    commit_all here
    (cd "$TEST_DIR/second" && joy add task "There" >/dev/null && commit_all there)

    run git pull --no-rebase --no-edit -q "$TEST_DIR/second" "$BRANCH"
    [ "$status" -eq 0 ]
    [ "$(writer_files "$(today)")" -eq 2 ]
    log_grep -q "$A_ID item.created"
    [ "$(log_grep -c 'item.created')" -eq 2 ]
}

@test "flush folds a closed day into one file and leaves today alone" {
    joy init --name "Test" >/dev/null
    ID=$(joy add task "Old work" | created_id)
    age_log_day "$(today)" 2026-01-15
    joy edit "$ID" --priority high >/dev/null
    commit_all work

    run joy log verify
    [ "$status" -eq 0 ]
    run joy log flush
    [ "$status" -eq 0 ]
    [[ "$output" == *"2026-01-15-"* ]]
    [ ! -d .joy/logs/2026-01-15 ]
    [ "$(flush_files 2026-01-15)" -eq 1 ]
    [ "$(writer_files "$(today)")" -eq 1 ]
    run joy log verify
    [ "$status" -eq 0 ]
    run joy log "$ID"
    [[ "$output" == *"item.created"* ]]
    # a flush with nothing closed changes nothing
    run joy log flush
    [ "$status" -eq 0 ]
    [[ "$output" == *"Nothing to flush"* ]]
}

@test "the same day flushed on two lines is the same file and merges cleanly" {
    joy init --name "Test" >/dev/null
    joy add task "Old work" >/dev/null
    age_log_day "$(today)" 2026-01-15
    commit_all work
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    joy log flush >/dev/null
    commit_all "flush a"
    git checkout -q "$BRANCH"
    git checkout -q -b branch-b
    joy log flush >/dev/null
    commit_all "flush b"

    run git merge --no-edit -q branch-a
    [ "$status" -eq 0 ]
    [ "$(flush_files 2026-01-15)" -eq 1 ]
    [ -z "$(git diff branch-a -- .joy/logs)" ]
}

@test "a late arrival gets a further flush file and every event shows once" {
    joy init --name "Test" >/dev/null
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    A_ID=$(joy add task "From a" | created_id)
    age_log_day "$(today)" 2026-01-15 "$(branch_writers)"
    commit_all a
    git checkout -q "$BRANCH"
    B_ID=$(joy add task "On main" | created_id)
    age_log_day "$(today)" 2026-01-15 "$(branch_writers)"
    joy log flush >/dev/null
    commit_all "flush main"

    run git merge --no-edit -q branch-a
    [ "$status" -eq 0 ]
    joy log flush >/dev/null
    commit_all "flush the late file"
    [ "$(flush_files 2026-01-15)" -eq 2 ]
    run joy log --all
    [ "$(echo "$output" | grep -c "$A_ID - item.created")" -eq 1 ]
    [ "$(echo "$output" | grep -c "$B_ID - item.created")" -eq 1 ]
    run joy log verify
    [ "$status" -eq 0 ]
}

@test "an old day file becomes the same flush file in every checkout" {
    joy init --name "Test" >/dev/null
    printf '%s\n' \
        '2026-01-10T09:00:00.000Z JOY-0001 item.created [a@example.com]' \
        '2026-01-10T09:05:00.000Z JOY-0001 item.status_changed "new -> open" [a@example.com]' \
        > .joy/logs/2026-01-10.log
    commit_all "old log"
    clone_to "$TEST_DIR/second"
    BRANCH=$(git symbolic-ref --short HEAD)

    joy log flush >/dev/null
    commit_all "flush here"
    (cd "$TEST_DIR/second" && joy log flush >/dev/null && commit_all "flush there")

    [ ! -f .joy/logs/2026-01-10.log ]
    here=$(ls .joy/logs/2026-01-10-*.yaml)
    there=$(cd "$TEST_DIR/second" && ls .joy/logs/2026-01-10-*.yaml)
    [ "$here" = "$there" ]
    cmp "$here" "$TEST_DIR/second/$there"
    grep -q 'w: "00000000-00000000", n: 2' "$here"
    # git sees a removed file and an added one, not a rename: the lines
    # do not look alike
    run git show --find-renames --name-status --format= HEAD
    [[ "$output" != *"R"[0-9]* ]]

    run git pull --no-rebase --no-edit -q "$TEST_DIR/second" "$BRANCH"
    [ "$status" -eq 0 ]
    run joy log verify
    [ "$status" -eq 0 ]
}

@test "an old day file flushed on one line and unchanged on the other merges cleanly" {
    joy init --name "Test" >/dev/null
    echo '2026-01-10T09:00:00.000Z JOY-0001 item.created [a@example.com]' > .joy/logs/2026-01-10.log
    commit_all "old log"
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    joy log flush >/dev/null
    commit_all "flush a"
    git checkout -q "$BRANCH"
    git checkout -q -b branch-b
    joy add task "Other work" >/dev/null
    commit_all b

    run git merge --no-edit -q branch-a
    [ "$status" -eq 0 ]
    [ ! -f .joy/logs/2026-01-10.log ]
    [ "$(flush_files 2026-01-10)" -eq 1 ]
}

@test "accepted: an older joy appends to an old day file another line flushed" {
    # git reports modify/delete; no merge driver runs for that. Keeping
    # the file and flushing again gives a further flush file, and every
    # event shows once.
    joy init --name "Test" >/dev/null
    echo '2026-01-10T09:00:00.000Z JOY-0001 item.created [a@example.com]' > .joy/logs/2026-01-10.log
    commit_all "old log"
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b older-joy
    echo '2026-01-10T23:59:00.000Z JOY-0001 comment.added [b@example.com]' >> .joy/logs/2026-01-10.log
    commit_all "older joy"
    git checkout -q "$BRANCH"
    joy log flush >/dev/null
    commit_all "flush"

    run git merge --no-edit -q older-joy
    [ "$status" -ne 0 ]
    run git status --porcelain -- .joy/logs/2026-01-10.log
    [[ "$output" == "DU "* ]]

    git add .joy/logs/2026-01-10.log
    git commit --no-edit -q
    joy log flush >/dev/null
    commit_all "flush again"
    [ "$(flush_files 2026-01-10)" -eq 2 ]
    run joy log --all
    [ "$(echo "$output" | grep -c 'JOY-0001 - item.created')" -eq 1 ]
    [ "$(echo "$output" | grep -c 'JOY-0001 - comment.added')" -eq 1 ]
}

@test "accepted: a squash merge and more work on the same branch that day" {
    # The squash commit adds the branch's writer file on main; the branch
    # appends to it the same day. Without the driver git stops on
    # add/add; joy's driver takes the longer side.
    joy init --name "Test" >/dev/null
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b feature
    joy add task "First" >/dev/null
    commit_all first
    git checkout -q "$BRANCH"
    git merge --squash -q feature
    git commit -q -m "squash [no-item]"
    git checkout -q feature
    SECOND=$(joy add task "Second" | created_id)
    commit_all second
    git checkout -q "$BRANCH"

    run merge_without_joy feature
    [ "$status" -ne 0 ]
    git merge --abort

    run git merge --no-edit -q feature
    [ "$status" -eq 0 ]
    log_grep -q "$SECOND item.created"
    [ "$(log_grep -c 'item.created')" -eq 2 ]
    run joy log verify
    [ "$status" -eq 0 ]
}

@test "accepted: merged, more work the same day, the target flushed in between" {
    # The branch's writer file of a day was merged, the branch appended
    # to it that day, and main flushed the day before the second merge:
    # git reports modify/delete and no merge driver runs. Keeping the
    # file and flushing again resolves it; every event shows once.
    joy init --name "Test" >/dev/null
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b feature
    joy add task "First" >/dev/null
    age_log_day "$(today)" 2026-01-15 "$(branch_writers)"
    commit_all first
    git checkout -q "$BRANCH"
    git merge --no-edit -q feature
    git checkout -q feature
    SECOND=$(joy add task "Second" | created_id)
    age_log_day "$(today)" 2026-01-15 "$(branch_writers)"
    commit_all second
    git checkout -q "$BRANCH"
    joy log flush >/dev/null
    commit_all "flush"

    run git merge --no-edit -q feature
    [ "$status" -ne 0 ]
    run git status --porcelain -- .joy/logs/2026-01-15
    [[ "$output" == "DU "* ]]
    git add .joy/logs
    git commit --no-edit -q
    joy log flush >/dev/null
    commit_all "flush again"
    [ "$(flush_files 2026-01-15)" -eq 2 ]
    run joy log --all
    [ "$(echo "$output" | grep -c "$SECOND - item.created")" -eq 1 ]
    [ "$(echo "$output" | grep -c 'item.created')" -eq 2 ]
    run joy log verify
    [ "$status" -eq 0 ]
}

@test "an item file holds no updated and joy shows it from the log" {
    joy init --name "Test" >/dev/null
    ID=$(joy add task "Shown" | created_id)
    FILE=$(ls .joy/items/"$ID"*.yaml)
    ! grep -q '^updated' "$FILE"
    joy edit "$ID" --priority high >/dev/null
    run joy show "$ID" --json
    [[ "$output" == *'"updated"'* ]]
    run joy ls --updated 1d
    [[ "$output" == *"$ID"* ]]
}

@test "two branches change two fields of one item and merge cleanly" {
    joy init --name "Test" >/dev/null
    ID=$(joy add task "Both" --effort 2 | created_id)
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    joy edit "$ID" --priority high >/dev/null
    commit_all a
    git checkout -q "$BRANCH"
    git checkout -q -b branch-b
    joy edit "$ID" --effort 5 >/dev/null
    commit_all b

    # with blank lines between the fields, even without joy's driver
    run merge_without_joy branch-a
    [ "$status" -eq 0 ]
    FILE=$(ls .joy/items/"$ID"*.yaml)
    grep -q '^priority: high' "$FILE"
    grep -q '^effort: 5' "$FILE"
}

@test "both branches change one field: the side with the newer event wins" {
    joy init --name "Test" >/dev/null
    ID=$(joy add task "Contested" | created_id)
    commit_all init
    BRANCH=$(git symbolic-ref --short HEAD)

    git checkout -q -b branch-a
    joy edit "$ID" --priority high >/dev/null
    commit_all a
    git checkout -q "$BRANCH"
    git checkout -q -b branch-b
    sleep 1
    joy edit "$ID" --priority low >/dev/null
    commit_all b
    B_TIP=$(git rev-parse HEAD)

    run git merge --no-edit -q branch-a
    [ "$status" -eq 0 ]
    FILE=$(ls .joy/items/"$ID"*.yaml)
    grep -q '^priority: low' "$FILE"
    ! grep -q '^updated' "$FILE"

    # and the same from the other side
    git reset -q --hard branch-a
    run git merge --no-edit -q "$B_TIP"
    [ "$status" -eq 0 ]
    grep -q '^priority: low' "$FILE"
}

@test "joy log names the flush once days more than a month back are open" {
    joy init --name "Test" >/dev/null
    joy add task "Old work" >/dev/null
    run joy log
    [[ "$output" != *"joy log flush"* ]]
    age_log_day "$(today)" 2020-01-15
    run joy log
    [ "$(echo "$output" | grep -c 'joy log flush')" -eq 1 ]
    [[ "$output" == *"main branch"* ]]
    run joy log --json
    [[ "$output" != *"joy log flush"* ]]
    joy log flush >/dev/null
    run joy log
    [[ "$output" != *"joy log flush"* ]]
}
