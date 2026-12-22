#!/usr/bin/env bash
# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
#
# The end-to-end test of the macOS and Linux installer: what a customer
# does, done here. The script is fetched the way the website serves it and
# piped into sh (`curl -fsSL https://get.joyint.com/joy | sh`), it installs
# the real latest release, and the installed joy has to answer.
#
#   tests/end-to-end/install/check.sh [script]
#
# `script` is a URL (default: the published one) or the path of a local
# copy, for a change to the installer before it is served; a local copy is
# piped into sh the same way.
#
# Everything the installer writes stays in a sandbox: INSTALL_DIR for the
# binaries, HOME and XDG_CONFIG_HOME for the receipt beside them. The
# cargo-dist receipt is the one that bites: written to the real
# ~/.config/joy-cli, it makes the next `joy update` believe this machine
# has an installer-managed joy.
#
# Needs the network and curl; fails when either is missing.
set -euo pipefail

SCRIPT="${1:-https://get.joyint.com/joy}"
FAILED=0

ok()   { printf '  ok   %s\n' "$1"; }
fail() { printf '  FAIL %s : %s\n' "$1" "$2"; FAILED=1; }

command -v curl >/dev/null || { echo "curl is required" >&2; exit 1; }

# The installer, run the way a customer runs it, with the sandbox in its
# environment.
install_joy() {
    local home="$1" bin="$2"
    if [ -f "$SCRIPT" ]; then
        HOME="$home" XDG_CONFIG_HOME="$home/.config" INSTALL_DIR="$bin" sh < "$SCRIPT"
    else
        curl -fsSL "$SCRIPT" | HOME="$home" XDG_CONFIG_HOME="$home/.config" INSTALL_DIR="$bin" sh
    fi
}

# The paths the receipt claims this installer wrote, one per line. The
# receipt is one line written by the installer's own printf, so this reads
# it without a JSON tool the runner may not have.
receipt_files() {
    sed -n 's/.*"joy":{"files":\[\([^]]*\)\]}.*/\1/p' "$1" | tr ',' '\n' | tr -d '"'
}

# The binary names the receipt's cargo-dist `binaries` key claims, one per
# line. Read the same way and for the same reason.
receipt_binaries() {
    sed -n 's/.*"binaries":\[\([^]]*\)\].*/\1/p' "$1" | tr ',' '\n' | tr -d '"'
}

printf '\n  installer (sh): %s\n\n' "$SCRIPT"

if [ -f "$SCRIPT" ]; then
    text="$(cat "$SCRIPT")"
else
    text="$(curl -fsSL "$SCRIPT")" || { fail "the installer is served" "curl could not fetch $SCRIPT"; exit 1; }
fi
if printf '%s\n' "$text" | sh -n 2>/dev/null; then
    ok "the installer parses"
else
    fail "the installer parses" "$(printf '%s\n' "$text" | sh -n 2>&1 | head -1)"
    exit 1
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
home="$tmp/home" bin="$tmp/bin"
mkdir -p "$home"

if out="$(install_joy "$home" "$bin" 2>&1)"; then
    if [ -x "$bin/joy" ] && version="$("$bin/joy" --version 2>&1)"; then
        ok "the installer installs the latest release and joy answers ($version)"
    else
        fail "the installer installs the latest release and joy answers" "no runnable $bin/joy after the install"
    fi
else
    fail "the installer installs the latest release and joy answers" "$(printf '%s' "$out" | tail -3 | tr '\n' ' ')"
    exit 1
fi

if [ -x "$bin/joy-forge" ] && "$bin/joy-forge" version >/dev/null 2>&1; then
    ok "the connector is installed beside joy and answers its handshake"
else
    fail "the connector is installed beside joy and answers its handshake" "no joy-forge in $bin that answers \`joy-forge version\`"
fi

receipt="$home/.config/joy-cli/joy-cli-receipt.json"
if [ ! -f "$receipt" ]; then
    fail "the receipt names every installed file" "no receipt at $receipt"
else
    claimed="$(receipt_files "$receipt")"
    on_disk="$( { find "$bin" "$tmp/share" -type f 2>/dev/null || true; } | sort)"
    missing="" unclaimed=""
    old_ifs="$IFS"
    IFS=$'\n'
    for f in $claimed; do
        [ -n "$f" ] || continue
        [ -e "$f" ] || missing="${missing} ${f}"
    done
    for f in $on_disk; do
        [ -n "$f" ] || continue
        printf '%s\n' "$claimed" | grep -qxF "$f" || unclaimed="${unclaimed} ${f}"
    done
    IFS="$old_ifs"
    if [ -n "$missing" ]; then
        fail "the receipt names every installed file" "claimed but absent:${missing}"
    elif [ -n "$unclaimed" ]; then
        fail "the receipt names every installed file" "installed but unclaimed:${unclaimed}"
    else
        ok "the receipt names every installed file"
    fi

    if [ -e "$bin/host-keys.json" ]; then
        fail "the pin file stays out of the install directory" \
             "$bin/host-keys.json exists; a copy there shadows every later rotation"
    else
        ok "the pin file stays out of the install directory"
    fi

    if [ -f "$tmp/share/joy/host-keys.json" ]; then
        # The second run has to replace it, which is how a key rotation
        # reaches an installed machine.
        printf 'replaced\n' > "$tmp/share/joy/host-keys.json"
        if install_joy "$home" "$bin" >/dev/null 2>&1 &&
           ! grep -qx 'replaced' "$tmp/share/joy/host-keys.json"; then
            ok "a second run replaces the pin file"
        else
            fail "a second run replaces the pin file" \
                 "$tmp/share/joy/host-keys.json still holds the overwritten content"
        fi
    else
        fail "the pin file is installed in <prefix>/share/joy" "no $tmp/share/joy/host-keys.json"
    fi

    # Receipt first, disk second: every name in `binaries` is a binary
    # that lies in the install directory AND is claimed in `joy.files`. A
    # claim beyond that would make joy treat a `cargo install` or `brew`
    # copy as installer-managed.
    claimed_bins="$(receipt_binaries "$receipt")"
    claimed_now="$(receipt_files "$receipt")"
    wrong=""
    old_ifs="$IFS"
    IFS=$'\n'
    for b in $claimed_bins; do
        [ -n "$b" ] || continue
        if [ ! -x "$bin/$b" ]; then
            wrong="${wrong} ${b} (no such binary in the install directory)"
        elif ! printf '%s\n' "$claimed_now" | grep -qxF "$bin/$b"; then
            wrong="${wrong} ${b} (not named in joy.files)"
        fi
    done
    IFS="$old_ifs"
    if [ -z "$claimed_bins" ]; then
        fail "the receipt claims only binaries this run installed" "the receipt names no binary at all"
    elif [ -n "$wrong" ]; then
        fail "the receipt claims only binaries this run installed" "claimed but not installed here:${wrong}"
    else
        ok "the receipt claims only binaries this run installed ($(printf '%s' "$claimed_bins" | tr '\n' ' '))"
    fi
fi

printf '\n'
if [ "$FAILED" -ne 0 ]; then
    printf '  installer checks failed\n\n'
    exit 1
fi
printf '  all installer checks passed\n\n'
