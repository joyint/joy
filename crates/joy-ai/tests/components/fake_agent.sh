#!/bin/sh
# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
# A stand-in ACP agent for the lane tests: answers the four requests a
# chat turn sends and writes every session mode it is set to, one per
# line, into $FAKE_AGENT_LOG. It offers the mode ids Claude Code offers.
# $FAKE_AGENT_SILENT names one method it never answers (an agent that is
# alive but silent). A silent session/prompt first streams the text
# "partial answer" and is answered as cancelled once the cancel arrives;
# an answered one streams "full answer" first.
# $FAKE_AGENT_PIDS collects the pid of every start; only the first
# $FAKE_AGENT_SILENT_STARTS starts (default: all) are silent.
pids=${FAKE_AGENT_PIDS:-/dev/null}
echo $$ >> "$pids"
if [ -n "$FAKE_AGENT_SILENT_STARTS" ] && [ "$(wc -l < "$pids")" -gt "$FAKE_AGENT_SILENT_STARTS" ]; then
    FAKE_AGENT_SILENT=
fi
pending=
while IFS= read -r line; do
    case "$line" in
        *'"method":"session/cancel"'*)
            if [ -n "$pending" ]; then
                printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"cancelled"}}\n' "$pending"
                pending=
            fi
            continue ;;
    esac
    # two patterns, not one with \|, which only GNU sed knows
    id=$(printf '%s\n' "$line" | sed -n -e 's/.*"id":\("[^"]*"\).*/\1/p' -e t -e 's/.*"id":\([0-9][0-9]*\).*/\1/p')
    [ -n "$id" ] || continue
    case "$line" in
        *"\"method\":\"${FAKE_AGENT_SILENT:-none}\""*)
            pending=$id
            case "$line" in
                *'"method":"session/prompt"'*)
                    printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"partial answer"}}}}' ;;
            esac
            continue ;;
    esac
    case "$line" in
        *'"method":"initialize"'*)
            result='{"protocolVersion":1,"agentCapabilities":{}}' ;;
        *'"method":"session/new"'*)
            result='{"sessionId":"fake-session","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"acceptEdits","name":"Accept edits"},{"id":"plan","name":"Plan"},{"id":"bypassPermissions","name":"Bypass"}]}}' ;;
        *'"method":"session/set_mode"'*)
            printf '%s\n' "$line" | sed -n 's/.*"modeId":"\([^"]*\)".*/\1/p' >> "$FAKE_AGENT_LOG"
            result='{}' ;;
        *'"method":"session/prompt"'*)
            printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"full answer"}}}}'
            result='{"stopReason":"end_turn"}' ;;
        *)
            printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id"
            continue ;;
    esac
    printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$result"
done
