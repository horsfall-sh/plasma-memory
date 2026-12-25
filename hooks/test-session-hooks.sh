#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# The session brief, its cap, and the installer. A stand-in for curl answers; nothing is sent.
# Needs bash, jq. Writes only under a mktemp dir.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin" "$T/home/.claude"
cat > "$T/bin/curl" <<'C'
#!/bin/sh
printf '%s\n' "$*" >> "$STAND_IN_CALLS"
[ -z "${STAND_IN_DOWN:-}" ] || exit 7
printf '%s' "$STAND_IN_REPLY"
C
chmod +x "$T/bin/curl"
export HOME="$T/home" PATH="$T/bin:$PATH" STAND_IN_CALLS="$T/calls"
unset PLASMA_MEMORY_SCOPE PLASMA_MEMORY_SCOPES PLASMA_MEMORY_TOKEN PLASMA_MEMORY_TOKEN_FILE PLASMA_MEMORY_URL SETTINGS HOOK_DEST
export STAND_IN_REPLY='{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"BRIEF-OF-NOTES \"quoted\""}]}}'
fail=0
ok() { echo "PASS $1"; }; bad() { echo "FAIL $1"; fail=1; }
brief() { printf '{"cwd":"/x","session_id":"s"}' | bash "$HERE/session-brief.sh" | jq -r '.hookSpecificOutput.additionalContext'; }

# the brief: silent without a token or a line for the folder, and when the service is down
printf '* notes\n' > "$HOME/.claude/plasma-memory-scopes"
[ -z "$(brief)" ] && [ ! -e "$T/calls" ] && ok "no token: empty brief, no call" || bad "called without a token"
printf 'MADEUP-token\n' > "$HOME/.claude/plasma-memory-token"
[ "$(brief)" = 'BRIEF-OF-NOTES "quoted"' ] && ok "the brief of the folder's scope" || bad "brief: $(brief)"
grep -q '"scope":"notes"' "$T/calls" && ok "asked for the scope of the scopes file" || bad "wrong call"
grep -q MADEUP-token "$T/calls" && bad "the token is in curl's arguments" || ok "the token is in no argument"
[ -z "$(STAND_IN_DOWN=1 brief)" ] && ok "service down: empty brief" || bad "brief with the service down"
printf 'work/garden garden\n' > "$HOME/.claude/plasma-memory-scopes"; rm -f "$T/calls"
[ -z "$(brief)" ] && [ ! -e "$T/calls" ] && ok "a folder that no line matches: no call" || bad "called for an unmatched folder"

# the cap
long=$(printf 'é%.0s' $(seq 1 2000))
printf '#!/bin/sh\njq -nc --arg c "%s" %s\n' "$long" "'{hookSpecificOutput:{hookEventName:\"SessionStart\",additionalContext:\$c}}'" > "$T/long.sh"
got=$(echo '{}' | bash "$HERE/brief-cap.sh" sh "$T/long.sh" | jq -j '.hookSpecificOutput.additionalContext' | wc -c | tr -d ' ')
[ "$got" -le 1500 ] && [ "$got" -ge 1498 ] && ok "a long brief is cut to $got bytes" || bad "cap: $got bytes"
[ "$(echo '{}' | bash "$HERE/brief-cap.sh" false | jq -r '.hookSpecificOutput.additionalContext')" = "" ] && ok "a failing hook gives an empty brief" || bad "cap with a failing hook"

# the installer
S="$HOME/.claude/settings.json"
rm -f "$HOME/.claude/plasma-memory-scopes"
printf '{"model":"m","hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo other"}]}]}}\n' > "$S"
cp "$S" "$T/before.json"
bash "$HERE/install-session-hooks.sh" --dry-run >"$T/dry.json" 2>/dev/null
cmp -s "$S" "$T/before.json" && [ ! -e "$HOME/.claude/plasma-memory-hooks" ] && ok "--dry-run changes nothing" || bad "--dry-run changed something"
bash "$HERE/install-session-hooks.sh" >/dev/null 2>&1 || bad "install failed"
[ "$(jq -S . "$S")" = "$(jq -S . "$T/dry.json")" ] && ok "the dry run showed what is written" || bad "dry run differs"
[ "$(jq -r '.model' "$S")" = m ] && [ "$(jq '[.hooks.Stop[].hooks[].command]|length' "$S")" = 2 ] && ok "other settings and hooks are kept" || bad "lost a setting or a hook"
[ "$(ls "$S".bak-plasma-memory-* | wc -l | tr -d ' ')" = 1 ] && ok "settings.json was copied aside" || bad "no copy of settings.json"
cp "$S" "$T/once.json"; bash "$HERE/install-session-hooks.sh" >/dev/null 2>&1
cmp -s "$S" "$T/once.json" && [ "$(ls "$S".bak-plasma-memory-* | wc -l | tr -d ' ')" = 1 ] && ok "a second run changes nothing" || bad "second run changed settings"
grep -q '^[^#]' "$HOME/.claude/plasma-memory-scopes" && bad "the new scopes file stores something" || ok "the new scopes file stores nothing"
grep -q MADEUP-token "$S" && bad "the token is in settings.json" || ok "the token is not in settings.json"
PLASMA_MEMORY_URL="http://x/mcp';id;'" bash "$HERE/install-session-hooks.sh" >/dev/null 2>&1; [ "$?" = 2 ] && ok "an address with shell text is refused" || bad "took a bad address"
for url in http://127.0.0.1:3000/mcp http://localhost/mcp 'http://[::1]:3000/mcp' https://far.example/mcp; do
  warned=$(PLASMA_MEMORY_URL="$url" bash "$HERE/install-session-hooks.sh" --dry-run 2>&1 >/dev/null)
  case $warned in *unencrypted*) bad "warned about $url" ;; *) ok "no warning for $url" ;; esac
done
for url in http://far.example:3000/mcp http://127.0.0.1.far.example/mcp; do
  warned=$(PLASMA_MEMORY_URL="$url" bash "$HERE/install-session-hooks.sh" --dry-run 2>&1 >/dev/null)
  case $warned in *unencrypted*) ok "a warning for $url" ;; *) bad "no warning for $url" ;; esac
done
printf 'not json\n' > "$S"; bash "$HERE/install-session-hooks.sh" >/dev/null 2>&1; rc=$?
[ "$rc" = 1 ] && [ "$(cat "$S")" = "not json" ] && ok "a settings.json that is not JSON is left alone" || bad "broken settings.json: rc=$rc"
# an installed hook runs from the copy
printf '* notes\n' > "$HOME/.claude/plasma-memory-scopes"; rm -f "$S"; bash "$HERE/install-session-hooks.sh" >/dev/null 2>&1
cmd=$(jq -r '.hooks.SessionStart[0].hooks[0].command' "$S")
[ "$(printf '{"cwd":"/x"}' | bash -c "$cmd" | jq -r '.hookSpecificOutput.additionalContext')" = 'BRIEF-OF-NOTES "quoted"' ] && ok "the installed brief hook runs" || bad "installed brief hook"
exit $fail
