#!/usr/bin/env bats
# End-to-end tests of `just guard-comments` in a small repository with an
# invented author. The same file in every Joyint repository with a `just
# release`.

setup() {
    JUSTFILE="$(cd "$BATS_TEST_DIRNAME/../../.." && pwd)/justfile"
    W="$(mktemp -d)"
    cd "$W"
    export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
    git init -q -b main
    git -c user.name="Rosa Mark" -c user.email=rosa@people.test commit -q --allow-empty -m one
    git -c user.name="Joy CI" -c user.email=joy-ci@localhost commit -q --allow-empty -m two
    git -c user.name=rm-dev -c user.email=1+rm-dev@users.noreply.github.com commit -q --allow-empty -m three
}

teardown() {
    rm -rf "$W"
}

guard() {
    run just --justfile "$JUSTFILE" --working-directory "$W" guard-comments
}

# The line `$1` is reported with `$2`.
reported() {
    [ "$status" -ne 0 ]
    [[ "$output" == *"$1: $2: "* ]] || { echo "missing $1: $2 in: $output"; return 1; }
}

@test "ids, names and dates in comments are reported in every kind of file" {
    mkdir -p src tests
    cat > src/a.rs <<'END'
fn a() {} // as in JOY-0001-AB
/* Rosa wanted
   it since 2020-01-02 */
END
    cat > src/b.ts <<'END'
const a = `${b("`")}`; // rm-dev, May 2020
/** JAPP-MS-01 */
END
    printf 'a {} /* Rosa Mark */\n' > src/c.css
    printf 'a: 1 # 2020-01-02\n' > d.yml
    printf '# Rosa\n' > justfile
    printf '# 2020-01-02\n' > .env.example
    cat > tests/e.test.ts <<'END'
it.each([1])("does it (JI-0001)", () => {});
END
    guard
    reported src/a.rs:1 "item id JOY-0001-AB"
    reported src/a.rs:2 "name Rosa"
    reported src/a.rs:3 "date 2020-01-02"
    reported src/b.ts:1 "name rm-dev"
    reported src/b.ts:1 "date May 2020"
    reported src/b.ts:2 "item id JAPP-MS-01"
    reported src/c.css:1 "name Rosa Mark"
    reported d.yml:1 "date 2020-01-02"
    reported justfile:1 "name Rosa"
    reported .env.example:1 "date 2020-01-02"
    reported tests/e.test.ts:1 "item id JI-0001"
}

@test "ids in text that ships are reported" {
    mkdir -p src docs/user crates/x/data
    printf 'fn a() { fail("refused (JP-0001-AB)") }\n' > src/a.rs
    printf 'description = "a crate (JI-0001-AB)"\n' > Cargo.toml
    printf 'joy show JOY-0001\n' > docs/user/Guide.md
    printf 'text: JOY-0002\n' > crates/x/data/SKILL.md
    guard
    reported src/a.rs:1 "item id JP-0001-AB"
    reported Cargo.toml:1 "item id JI-0001-AB"
    reported docs/user/Guide.md:1 "item id JOY-0001"
    reported crates/x/data/SKILL.md:1 "item id JOY-0002"
}

@test "look-alikes pass" {
    mkdir -p src tests docs/dev
    cat > src/a.rs <<'END'
// Copyright (c) 2020 Rosa Mark
// Mark the row, then mark the next one: MPS-0001-AB, `2020-01-02`, "2020-01-03".
// rosa@people.test and /home/rosa stay, and so does joy-ci.
fn a() { b('"', "// Rosa 2020-01-02", r#"" // Rosa "#) }
#[cfg(test)]
mod tests {
    const A: &str = "JOY-0001";
}
END
    cat > src/b.js <<'END'
const a = "# Rosa", b = '// Rosa', c = `
// Rosa ${"2020-01-02"}`, d = /[/"]\/\/ Rosa/;
END
    printf 'a: "x # Rosa"\n' > c.yml
    printf 'cat <<X\n# Rosa 2020-01-02\nX\n' > d.sh
    printf 'const a = "JOY-0001";\n' > tests/e.test.ts
    printf 'See JOY-0001, Rosa, 2020-01-02.\n' > docs/dev/Notes.md
    guard
    echo "$output"
    [ "$status" -eq 0 ]
    [[ "$output" == *"not checked as names: Mark"* ]]
}

@test "a shallow checkout says that it knows only its own authors" {
    git clone -q --depth 1 "file://$W" shallow
    W="$W/shallow"
    printf '// Rosa, rm-dev\n' > "$W/a.js"
    guard
    reported a.js:1 "name rm-dev"
    [[ "$output" != *Rosa:* ]]
    rm "$W/a.js"
    guard
    [ "$status" -eq 0 ]
    [[ "$output" == *"shallow checkout"* ]]
}
