#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# SessionStart hook: puts a short brief of the folder's scope into the new session (what must
# always hold, the state of things, recent decisions). Needs bash, jq and curl.
#
# Reads the hook JSON on stdin ({cwd, session_id}) and prints
#   {"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"<brief>"}}
# Any failure (no token, no scope, no answer in 10 s) gives an empty brief: a memory that is
# down never holds a session back.
#
# Settings as for harvest.sh, and PLASMA_MEMORY_BUDGET (tokens, default 1200).
set -uo pipefail

MEMORY_URL="${PLASMA_MEMORY_URL:-http://127.0.0.1:3000/mcp}"
TOKEN="${PLASMA_MEMORY_TOKEN:-}"
TOKEN_FILE="${PLASMA_MEMORY_TOKEN_FILE:-$HOME/.claude/plasma-memory-token}"
if [ -z "$TOKEN" ] && [ -r "$TOKEN_FILE" ]; then TOKEN=$(tr -d '\r\n' < "$TOKEN_FILE"); fi
BUDGET="${PLASMA_MEMORY_BUDGET:-1200}"

command -v jq >/dev/null 2>&1 || exit 0

emit_empty() {
  jq -nc '{hookSpecificOutput:{hookEventName:"SessionStart",additionalContext:""}}'
  exit 0
}

SELF_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scope-map.sh
[ -f "$SELF_DIR/scope-map.sh" ] && . "$SELF_DIR/scope-map.sh"
declare -F scope_for >/dev/null || emit_empty
[ -n "$TOKEN" ] || emit_empty

hook=$(cat)
cwd=$(jq -r '.cwd // empty' <<<"$hook" 2>/dev/null || true)
scope=$(scope_for "${cwd:-$PWD}") || emit_empty

payload=$(jq -nc --arg s "$scope" --argjson b "$BUDGET" \
  '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"memory_session_brief",arguments:{scope:$s,token_budget:$b}}}') || emit_empty

resp=$(curl -s -m10 -X POST "$MEMORY_URL" \
  -H @<(printf 'authorization: Bearer %s\n' "$TOKEN") -H "content-type: application/json" \
  -d "$payload" 2>/dev/null) || emit_empty

brief=$(jq -r '.result.content[0].text // empty' <<<"$resp" 2>/dev/null || true)
[ -n "$brief" ] || emit_empty

# jq --arg carries the text as it is: it cannot break the JSON.
jq -nc --arg ctx "$brief" '{hookSpecificOutput:{hookEventName:"SessionStart",additionalContext:$ctx}}'
exit 0
