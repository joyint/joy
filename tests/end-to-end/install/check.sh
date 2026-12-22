#!/usr/bin/env bash
# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
#
# The end-to-end test of the release installer on Linux and macOS: what a
# customer without a package manager does, done here.
#
#   1. A fresh install: the installer of the latest release, piped into
#      sh as the README says, and the installed joy and joy-forge answer.
#   2. An update: the installer of the release before it, then
#      `joy update --force`, after which joy is the latest release and
#      joy-forge is there and answers.
#
#   tests/end-to-end/install/check.sh
#
# The tags come from the GitHub releases API. Each case runs with a HOME
# of its own, so the install directory (~/.local/bin), the receipt and
# the shell profile the installer extends are the sandbox's, not this
# machine's. Needs the network and curl; fails when either is missing.
set -euo pipefail

REPO="joyint/joy"
FAILED=0

ok()   { printf '  ok   %s\n' "$1"; }
fail() { printf '  FAIL %s : %s\n' "$1" "$2"; FAILED=1; }

command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }

# The published releases, newest first, without drafts and prereleases
# (the rolling `nightly` is a prerelease). Every release object carries
# tag_name, draft and prerelease once, in that order; the assets inside it
# carry none of them. In CI the job token lifts the API's rate limit.
tags="$(curl -fsSL ${GITHUB_TOKEN:+-H "Authorization: Bearer $GITHUB_TOKEN"} \
        "https://api.github.com/repos/$REPO/releases?per_page=20" |
    grep -oE '"(tag_name|draft|prerelease)": *("[^"]*"|true|false)' |
    awk -F': *' '
        /tag_name/   { gsub(/"/, "", $2); tag = $2 }
        /draft/      { draft = $2 }
        /prerelease/ { if (draft == "false" && $2 == "false") print tag }')"
latest="$(printf '%s\n' "$tags" | sed -n 1p)"
previous="$(printf '%s\n' "$tags" | sed -n 2p)"
if [ -z "$latest" ] || [ -z "$previous" ]; then
    echo "the releases API named no latest and previous release: '$latest' '$previous'" >&2
    exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The installer of one release, run as a customer runs it, in a sandbox.
install_release() {
    local home="$1" url="$2"
    mkdir -p "$home"
    curl -fsSL "$url" | env HOME="$home" XDG_CONFIG_HOME="$home/.config" sh
}

# The version a joy names, "joy 0.24.2" -> "0.24.2".
version_of() { "$1" --version 2>&1 | awk '{print $NF}'; }

# An install directory that holds joy and joy-forge and nothing else of
# joy's. Asserted where every installer that ran is one of a release
# after 0.24.2 (the version given is the oldest of them); 0.24.2 and the
# releases before it put a third program there, and a later installer
# leaves it in place.
only_joy_and_forge() {
    local name="$1" bin="$2" version="$3" found
    if [ "$(printf '%s\n' 0.24.2 "$version" | sort -V | tail -n 1)" = 0.24.2 ]; then
        printf '  --   %s: not asserted for %s\n' "$name" "$version"
        return
    fi
    found="$(ls "$bin" | grep '^joy' | tr '\n' ' ')"
    if [ "$found" = "joy joy-forge " ]; then
        ok "$name"
    else
        fail "$name" "found: $found"
    fi
}

printf '\n  release installer (sh): latest %s, previous %s\n\n' "$latest" "$previous"

# -- 1. a fresh install of the latest release ---------------------------

home="$tmp/fresh"
url="https://github.com/$REPO/releases/latest/download/joy-cli-installer.sh"
if out="$(install_release "$home" "$url" 2>&1)"; then
    joy="$home/.local/bin/joy"
    if [ -x "$joy" ] && [ "$(version_of "$joy")" = "${latest#v}" ]; then
        ok "a fresh install puts joy ${latest#v} in ~/.local/bin"
    else
        fail "a fresh install puts joy ${latest#v} in ~/.local/bin" "found: $(ls "$home/.local/bin" 2>&1 | tr '\n' ' ')"
    fi
    if "$home/.local/bin/joy-forge" version >/dev/null 2>&1; then
        ok "a fresh install puts joy-forge beside joy and it answers"
    else
        fail "a fresh install puts joy-forge beside joy and it answers" "no joy-forge that answers \`joy-forge version\`"
    fi
    only_joy_and_forge "a fresh install puts nothing but joy and joy-forge into ~/.local/bin" "$home/.local/bin" "${latest#v}"
else
    fail "the installer of $latest runs" "$(printf '%s' "$out" | tail -3 | tr '\n' ' ')"
fi

# -- 2. the previous release, then joy update ---------------------------

home="$tmp/update"
url="https://github.com/$REPO/releases/download/$previous/joy-cli-installer.sh"
if out="$(install_release "$home" "$url" 2>&1)"; then
    joy="$home/.local/bin/joy"
    if [ "$(version_of "$joy")" = "${previous#v}" ]; then
        ok "the installer of $previous installs joy ${previous#v}"
    else
        fail "the installer of $previous installs joy ${previous#v}" "joy --version says $(version_of "$joy")"
    fi
    if out="$(cd "$home" && env HOME="$home" XDG_CONFIG_HOME="$home/.config" "$joy" update --force 2>&1)"; then
        now="$(version_of "$joy")"
        if [ "$now" = "${latest#v}" ]; then
            ok "joy update --force brings joy from ${previous#v} to ${latest#v}"
        else
            fail "joy update --force brings joy from ${previous#v} to ${latest#v}" "joy --version says $now; update said: $(printf '%s' "$out" | tail -3 | tr '\n' ' ')"
        fi
    else
        fail "joy update --force brings joy from ${previous#v} to ${latest#v}" "exit $?: $(printf '%s' "$out" | tail -3 | tr '\n' ' ')"
    fi
    if "$home/.local/bin/joy-forge" version >/dev/null 2>&1; then
        ok "after the update joy-forge is there and answers"
    else
        fail "after the update joy-forge is there and answers" "no joy-forge that answers \`joy-forge version\`"
    fi
    only_joy_and_forge "after the update ~/.local/bin holds nothing but joy and joy-forge" "$home/.local/bin" "${previous#v}"
else
    fail "the installer of $previous runs" "$(printf '%s' "$out" | tail -3 | tr '\n' ' ')"
fi

printf '\n'
if [ "$FAILED" -ne 0 ]; then
    printf '  installer checks failed\n\n'
    exit 1
fi
printf '  all installer checks passed\n\n'
