#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Sends every transcript that is not stored yet, pass after pass, until none is left.
#   backfill.sh                 the transcripts of this machine (~/.claude/projects)
#   backfill.sh --archive DIR   older ones kept elsewhere (a tree of <project>/<session>.jsonl)
# Safe to run again: each run goes on from where the last one stopped. An archive has its own
# state folder, so it never disturbs that of the live transcripts.
# Exit 0: complete. 1: not complete (the numbers are printed).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
H="${BACKFILL_HARVEST:-$HERE/harvest.sh}"
PASSES="${BACKFILL_PASSES:-200}"
if [ "${1:-}" = "--archive" ]; then
  [ -d "${2:-}" ] || { echo "backfill: --archive needs a directory" >&2; exit 2; }
  export HARVEST_PROJECTS="$2"
  # HOME is switched below; the token and the scopes file stay the real ones.
  export PLASMA_MEMORY_TOKEN_FILE="${PLASMA_MEMORY_TOKEN_FILE:-$HOME/.claude/plasma-memory-token}"
  export PLASMA_MEMORY_SCOPES="${PLASMA_MEMORY_SCOPES:-$HOME/.claude/plasma-memory-scopes}"
  AH="${BACKFILL_STATE_HOME:-$HOME/.claude/backfill-home}"
  mkdir -p "$AH/.claude"; export HOME="$AH"
fi
# Completion is an exact integer test (unread bytes == 0): a rounded ratio can show 1.000000 with a tail left.
cov() { bash "$H" --stats | awk '$1=="harvest_unread_bytes"{print $2}'; }
p=0; last=""
while [ "$p" -lt "$PASSES" ]; do
  p=$((p+1))
  rc=0; out=$(HARVEST_FOREGROUND=1 bash "$H" --all) || rc=$?
  if [ "$rc" != 0 ]; then echo "backfill: harvest --all failed (exit $rc); see the harvest: line above" >&2; exit "$rc"; fi
  n=$(sed -n 's/^harvested \([0-9]*\) new.*/\1/p' <<<"$out")
  c=$(cov)
  echo "backfill: pass $p new_episodes=${n:-0} unread_bytes=$c"
  if [ "$c" = 0 ]; then break; fi
  # coverage did not move and nothing was sent: stalled (lock held, send failing); stop, do not spin
  if [ "$c" = "$last" ] && [ "${n:-0}" = "0" ]; then echo "backfill: no progress at coverage $c; stopping" >&2; bash "$H" --stats; exit 1; fi
  last="$c"
done
bash "$H" --stats
[ "$(cov)" = 0 ]
