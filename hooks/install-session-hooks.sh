#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Puts the session hooks into Claude Code on this machine. Needs bash 3.2 or newer, jq and curl.
#
#   install-session-hooks.sh             install, or bring up to date; a second run changes nothing
#   install-session-hooks.sh --dry-run   print the settings.json it would write; change nothing
#
# It copies the scripts to ~/.claude/plasma-memory-hooks, so that the hooks do not depend on
# where this checkout is, and adds to ~/.claude/settings.json:
#   SessionStart (startup, resume)  a short brief of the folder's scope, and in the background a
#                                   pass over every transcript not stored yet
#   Stop, SessionEnd                store this session's new turns
# Other hooks are kept. settings.json is copied aside before a change.
#
# It writes your scopes file (~/.claude/plasma-memory-scopes) from scopes.example when there is
# none. That file stores NOTHING until you add a line to it.
#
# Settings: PLASMA_MEMORY_URL (written into the hooks when set), SETTINGS (another settings.json),
# HOOK_DEST (another folder for the scripts). The token is read by the hooks themselves from
# ~/.claude/plasma-memory-token; it is never written into settings.json.
set -euo pipefail
DRY=0
case "${1:-}" in
  '') ;;
  --dry-run) DRY=1 ;;
  *) echo "usage: install-session-hooks.sh [--dry-run]" >&2; exit 2 ;;
esac
command -v jq >/dev/null 2>&1 || { echo "install-session-hooks: needs jq" >&2; exit 1; }
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEST="${HOOK_DEST:-$HOME/.claude/plasma-memory-hooks}"
SETTINGS="${SETTINGS:-$HOME/.claude/settings.json}"
SCOPES="${PLASMA_MEMORY_SCOPES:-$HOME/.claude/plasma-memory-scopes}"
TOKEN_FILE="$HOME/.claude/plasma-memory-token"
SCRIPTS="session-brief.sh brief-cap.sh scope-map.sh harvest.sh backfill.sh"

for f in $SCRIPTS scopes.example; do
  [ -f "$SRC/$f" ] || { echo "install-session-hooks: $f is not beside this script" >&2; exit 1; }
done

# The address goes into a command line in settings.json, so only an address may be in it.
env_prefix=""
if [ -n "${PLASMA_MEMORY_URL:-}" ]; then
  url_re='^https?://[][A-Za-z0-9._:/-]+$'
  [[ "$PLASMA_MEMORY_URL" =~ $url_re ]] || { echo "install-session-hooks: PLASMA_MEMORY_URL is not an http(s) address" >&2; exit 2; }
  env_prefix="PLASMA_MEMORY_URL='$PLASMA_MEMORY_URL' "
  here_re='^http://(127\.[0-9.]+|localhost|\[::1\])([:/]|$)'
  if [[ "$PLASMA_MEMORY_URL" == http://* && ! "$PLASMA_MEMORY_URL" =~ $here_re ]]; then
    echo "install-session-hooks: warning: $PLASMA_MEMORY_URL is neither this computer nor https: the token and your session text cross the network unencrypted" >&2
  fi
fi
# The folder goes into the same command lines, between double quotes.
case "$DEST" in
  *[\"\$\`\\]*) echo "install-session-hooks: the folder for the scripts must hold no quote, \$, backquote or backslash" >&2; exit 2 ;;
  */plasma-memory-hooks) ;;
  *) echo "install-session-hooks: the folder for the scripts must be named plasma-memory-hooks" >&2; exit 2 ;;
esac

brief="${env_prefix}bash \"$DEST/brief-cap.sh\" bash \"$DEST/session-brief.sh\""
sweep="${env_prefix}bash \"$DEST/harvest.sh\" --all --background"
harv="${env_prefix}bash \"$DEST/harvest.sh\""

old='{}'
[ ! -f "$SETTINGS" ] || old=$(cat "$SETTINGS")
# Take out our own entries, drop the groups that leaves empty, then add the present set.
new=$(jq --arg brief "$brief" --arg sweep "$sweep" --arg harv "$harv" '
  def ours: (.command // "") | contains("/plasma-memory-hooks/");
  def strip($ev): if .hooks[$ev] then .hooks[$ev] |= (map(if any(.hooks[]?; ours) then (.hooks |= map(select(ours | not)) | select((.hooks | length) > 0)) else . end)) else . end;
  .hooks = (.hooks // {})
  | strip("SessionStart") | strip("Stop") | strip("SessionEnd")
  | .hooks.SessionStart = ((.hooks.SessionStart // []) + [
      {matcher:"startup", hooks:[{type:"command", timeout:15, command:$brief},{type:"command", timeout:10, command:$sweep}]},
      {matcher:"resume",  hooks:[{type:"command", timeout:15, command:$brief},{type:"command", timeout:10, command:$sweep}]}
    ])
  | .hooks.Stop       = ((.hooks.Stop // [])       + [{hooks:[{type:"command", timeout:60, command:$harv}]}])
  | .hooks.SessionEnd = ((.hooks.SessionEnd // []) + [{hooks:[{type:"command", timeout:60, command:$harv}]}])
' <<<"$old") || { echo "install-session-hooks: $SETTINGS is not JSON this can read; nothing changed" >&2; exit 1; }

if [ "$DRY" = 1 ]; then printf '%s\n' "$new"; exit 0; fi

[ -r "$TOKEN_FILE" ] || echo "install-session-hooks: $TOKEN_FILE is not there; the hooks do nothing until it holds your caller token" >&2

mkdir -p "$DEST" "$(dirname "$SETTINGS")" "$(dirname "$SCOPES")"
for f in $SCRIPTS; do
  cp "$SRC/$f" "$DEST/$f"
  chmod 0755 "$DEST/$f"
done
if [ ! -e "$SCOPES" ]; then
  cp "$SRC/scopes.example" "$SCOPES"
  echo "install-session-hooks: wrote $SCOPES; nothing is stored until you add a line to it"
fi

if [ -f "$SETTINGS" ]; then
  if [ "$new" = "$(jq . <<<"$old")" ]; then
    echo "install-session-hooks: $SETTINGS is up to date; scripts copied to $DEST"
    exit 0
  fi
  cp -p "$SETTINGS" "$SETTINGS.bak-plasma-memory-$(date +%Y%m%d%H%M%S)"
fi
printf '%s\n' "$new" > "$SETTINGS"
echo "install-session-hooks: hooks written to $SETTINGS; scripts in $DEST"
