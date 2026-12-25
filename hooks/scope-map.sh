#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Which scope a folder's sessions go to. Sourced, never run, by harvest.sh and session-brief.sh.
#
# The map is your own file, ~/.claude/plasma-memory-scopes (or PLASMA_MEMORY_SCOPES). One line
# each: a piece of the folder's path, then the scope. The case of letters does not matter, and
# '*' and '?' work as in a file name.
#
#   garden        garden     # a folder with "garden" in its path
#   private       -          # "-": never stored, and it wins wherever the line stands
#   *             notes      # everything else
#
# Claude Code names a project's folder with '-' for each '/' and '.', so before matching, every
# run of characters other than letters and digits counts as one '-', in the piece and in the path.
# "work/garden" matches both /srv/you/work/garden and -srv-you-work-garden.
# Of the other lines the first that matches wins. PLASMA_MEMORY_SCOPE, when set, is the scope of
# every folder that is not "-". No file, or no matching line: the folder is not stored.

scopes_file() { printf '%s' "${PLASMA_MEMORY_SCOPES:-$HOME/.claude/plasma-memory-scopes}"; }
scopes_readable() { [ -r "$(scopes_file)" ]; }

# _scope_norm TEXT: lower case, each run of anything but letters, digits, '*' and '?' as one '-'.
_scope_norm() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | tr -c 'a-z0-9*?' '-' | tr -s '-'; }

# _scope_lines never|first PATH: print the scope of the first line of that sort that matches.
_scope_lines() {
  local want="$1" path pattern="" scope="" rest=""
  scopes_readable || return 1
  path=$(_scope_norm "$2")
  while read -r pattern scope rest || [ -n "$pattern" ]; do
    case "$pattern" in ''|'#'*) pattern=""; continue;; esac
    if [ -z "$scope" ] || { [ "$want" = never ] && [ "$scope" != - ]; }; then pattern=""; continue; fi
    pattern=$(_scope_norm "$pattern")
    # shellcheck disable=SC2254 # the piece is a pattern on purpose
    case "$path" in *$pattern*) printf '%s\n' "$scope"; return 0;; esac
    pattern=""
  done < "$(scopes_file)"
  return 1
}

never_stored() { _scope_lines never "$1" >/dev/null; }

# scope_for PATH: print the scope, or return 1 when the folder is not to be stored.
scope_for() {
  local s
  never_stored "$1" && return 1
  if [ -n "${PLASMA_MEMORY_SCOPE:-}" ]; then printf '%s\n' "$PLASMA_MEMORY_SCOPE"; return 0; fi
  s=$(_scope_lines first "$1") || return 1
  printf '%s\n' "$s"
}
