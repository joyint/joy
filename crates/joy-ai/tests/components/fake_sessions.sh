#!/bin/sh
# Copyright (c) 2026 Joydev GmbH (joydev.com)
# SPDX-License-Identifier: MIT
# A stand-in ACP agent that keeps several sessions and saves them. Everything
# lies in $FAKE_AGENT_DIR:
#   log              one line per request: <pid> <method> <session> <value>
#   sessions/<id>    every prompt the session has taken, one per line
#   sessions/<id>.cents  what the session has cost
# $FAKE_AGENT_OFFERS names what it offers: resume, load, none. A file in
# $FAKE_AGENT_DIR steers the next request and is used up:
#   hold    the prompt is answered only after the answer to another one
#   fail    the prompt is taken and answered with an error
#   refuse  the prompt is taken and refused
#   late    the cost of a loaded session is named in its next turn, not before
#   anew    resume, load: the session counts its cost from zero again
#   spend   the prompt costs twenty cents and is answered once it is cancelled
#   login   resume, load: the agent wants its login
#   mute    resume, load: no answer
# Any other prompt costs five cents.
dir=$FAKE_AGENT_DIR
mkdir -p "$dir/sessions"
count=0
held=
spending=

field() { printf '%s\n' "$line" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
send() { printf '%s\n' "$1"; }
update() { send "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"$1\",\"update\":$2}}"; }
say() { update "$1" "{\"sessionUpdate\":\"agent_message_chunk\",\"content\":{\"type\":\"text\",\"text\":\"$2\"}}"; }
answer() { send "{\"jsonrpc\":\"2.0\",\"id\":$1,\"result\":$2}"; }
fault() { send "{\"jsonrpc\":\"2.0\",\"id\":$1,\"error\":{\"code\":$2,\"message\":\"$3\"}}"; }
cents() { cat "$dir/sessions/$1.cents"; }
usage() { update "$1" "{\"sessionUpdate\":\"usage_update\",\"used\":$2,\"size\":1000,\"cost\":{\"amount\":$(printf '%d.%02d' $(($2 / 100)) $(($2 % 100))),\"currency\":\"USD\"}}"; }
once() { [ -e "$dir/$1" ] && rm "$dir/$1"; }
release() {
    [ -n "$held" ] || return 0
    say "${held#* }" "answer of ${held#* }"
    answer "${held% *}" '{"stopReason":"end_turn"}'
    held=
}
state='"modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"plan","name":"Plan"},{"id":"acceptEdits","name":"Accept edits"}]}'

while IFS= read -r line; do
    case "$line" in
        *'"method":"session/cancel"'*)
            if [ -n "$spending" ]; then answer "$spending" '{"stopReason":"cancelled"}'; fi
            spending=
            continue ;;
    esac
    id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\("[^"]*"\).*/\1/p')
    [ -n "$id" ] || continue
    method=$(field method)
    sid=$(field sessionId)
    echo "$$ $method ${sid:--} $(field value)$(field modeId)" >> "$dir/log"
    case "$method" in
        initialize)
            case "$FAKE_AGENT_OFFERS" in
                resume) offers='"loadSession":true,"sessionCapabilities":{"resume":{}}' ;;
                load) offers='"loadSession":true' ;;
                *) offers= ;;
            esac
            answer "$id" "{\"protocolVersion\":1,\"agentCapabilities\":{$offers}}" ;;
        session/new)
            count=$((count + 1))
            sid="s-$$-$count"
            : > "$dir/sessions/$sid"
            echo 0 > "$dir/sessions/$sid.cents"
            answer "$id" "{\"sessionId\":\"$sid\",$state}" ;;
        session/resume | session/load)
            if once mute; then
                continue
            elif once login; then
                fault "$id" -32000 "login first"
            elif [ ! -e "$dir/sessions/$sid" ]; then
                fault "$id" -32002 "no such session"
            else
                if once anew; then echo 0 > "$dir/sessions/$sid.cents"; fi
                if [ "$method" = session/load ]; then
                    say "$sid" "an old answer"
                    [ -e "$dir/late" ] || { usage "$sid" 1; usage "$sid" "$(cents "$sid")"; }
                fi
                answer "$id" "{$state}"
            fi ;;
        session/set_mode | session/set_config_option)
            answer "$id" '{"configOptions":[]}' ;;
        session/prompt)
            printf '%s\n' "$line" >> "$dir/sessions/$sid"
            if once fail; then
                fault "$id" -32603 "the provider failed"
                release
                continue
            elif once refuse; then
                answer "$id" '{"stopReason":"refusal"}'
                continue
            elif once hold; then
                held="$id $sid"
                continue
            fi
            if once spend; then
                echo $(($(cents "$sid") + 20)) > "$dir/sessions/$sid.cents"
                usage "$sid" "$(cents "$sid")"
                spending=$id
                continue
            fi
            if once late; then usage "$sid" "$(cents "$sid")"; fi
            echo $(($(cents "$sid") + 5)) > "$dir/sessions/$sid.cents"
            say "$sid" "answer of $sid"
            usage "$sid" "$(cents "$sid")"
            answer "$id" '{"stopReason":"end_turn"}'
            release ;;
        *) fault "$id" -32601 "method not found" ;;
    esac
done
