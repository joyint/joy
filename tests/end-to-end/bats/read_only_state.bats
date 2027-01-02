#!/usr/bin/env bats
# A checkout in which `.joy` is read-only apart from the items, the jobs and the
# log: everything an AI member writes for its job works there.

load setup

teardown() {
    chmod -R u+w "$BATS_TEST_TMPDIR" 2>/dev/null || true
    cd /
    rm -rf "$TEST_DIR"
}

@test "an AI member works on its job where only items, jobs and the log are writable" {
    if on_windows; then skip "a directory is not made read-only with chmod on Windows"; fi
    if [ "$(id -u)" -eq 0 ]; then skip "nothing is read-only for root"; fi
    setup_human_auth
    joy project member add claude -c implement,create,jobs --passphrase "$TEST_PASSPHRASE"
    local token scope job
    token=$(joy auth token add claude --passphrase "$TEST_PASSPHRASE" | tr -d '"')
    joy add task "Scoped work"
    scope=$(joy ls 2>/dev/null | grep "Scoped work" | awk '{print $1}')
    joy add job "Deliver scoped work" "$scope"
    job=$(job_id "Deliver scoped work")
    joy assign "$job" claude
    git add -A
    git commit -qm "start [no-item]"

    git clone -q --no-hardlinks "$TEST_DIR" "$BATS_TEST_TMPDIR/copy"
    cd "$BATS_TEST_TMPDIR/copy"
    find .joy -mindepth 1 -maxdepth 1 ! -name items ! -name jobs ! -name logs \
        -exec chmod -R a-w {} +
    chmod a-w .joy
    run touch .joy/new.yaml .joy/members/new.yaml
    [ "$status" -ne 0 ]

    eval "$(joy auth --token "$token")"
    export JOY_SESSION
    joy show "$job"
    joy start "$scope"
    joy comment "$scope" "Started"
    joy edit "$scope" --title "Renamed work"
    joy comment "$job" "Which colour?"
    joy edit "$job" --feedback awaited
    grep -q "Started" .joy/items/"$scope"-renamed-work.yaml
    grep -q "feedback: awaited" .joy/jobs/"$job"-*.yaml
    log_grep -q "$scope item.status_changed"
    [ -z "$(git status --short | grep -vE ' \.joy/(items|jobs|logs)/')" ]
}

@test "the first joy command in the copies of a job leaves the code and the item state alone" {
    if on_windows; then skip "a directory is not made read-only with chmod on Windows"; fi
    if [ "$(id -u)" -eq 0 ]; then skip "nothing is read-only for root"; fi
    setup_human_auth
    joy add task "Scoped work"
    echo "target/" > .gitignore
    rm -f .gitattributes SECURITY.md
    git add -A
    git -c core.hooksPath=/dev/null commit -qm "start [no-item]"
    local copies="$BATS_TEST_TMPDIR/copies" start
    mkdir "$copies"
    git clone -q --no-hardlinks "$TEST_DIR" "$copies/worktree"
    git clone -q --no-hardlinks "$TEST_DIR" "$copies/joywork"
    chmod -R a-w "$copies/worktree/.joy"
    find "$copies/joywork/.joy" -mindepth 1 -maxdepth 1 ! -name items ! -name jobs ! -name logs \
        -exec chmod -R a-w {} +
    chmod a-w "$copies/joywork/.joy"
    cd "$copies/worktree"
    start=$(git rev-parse HEAD)

    JOY_WORKING_DIR="$copies/joywork" run joy ls
    [ "$status" -eq 0 ]
    [[ "$output" == *"synced this repo"* ]]
    [ "$(git rev-parse HEAD)" = "$start" ]
    [ -z "$(git status --porcelain)" ]
    git -C "$copies/joywork" diff --quiet "$start" -- .joy
    [ -z "$(git -C "$copies/joywork" status --porcelain -- .joy)" ]
}
