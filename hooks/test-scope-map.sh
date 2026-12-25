#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Which folder goes to which scope (scope-map.sh). Writes only under a mktemp dir.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
# shellcheck source=scope-map.sh
. "$HERE/scope-map.sh"
export PLASMA_MEMORY_SCOPES="$T/scopes"
unset PLASMA_MEMORY_SCOPE
fail=0
check() { # path want ("" = not stored)
  local got; got=$(scope_for "$1") || got=""
  if [ "$got" = "$2" ]; then echo "PASS $1 -> '${2}'"; else echo "FAIL $1 -> '$got', want '$2'"; fail=1; fi
}

check /srv/u/work/garden ""                      # no file
cp "$HERE/scopes.example" "$T/scopes"
check /srv/u/work/garden ""                      # the example stores nothing
printf '%s\n' 'work/garden garden # a comment' 'kitchen kitchen' '* notes' 'work/private -' > "$T/scopes"
check /srv/u/work/garden garden
check -srv-u-work-garden garden                  # the name Claude Code gives the folder
check /srv/u/Work/Garden/beds garden
check /x/Kitchen-app kitchen
check /x/elsewhere notes
check /srv/u/work/private ""                     # "-" wins over the "*" line before it
check -srv-u-work-private-garden ""
printf 'work/garden garden' > "$T/scopes"         # a last line with no newline
check /srv/u/work/garden garden
check /srv/u/work/kitchen ""
printf '%s\n' 'private -' > "$T/scopes"
PLASMA_MEMORY_SCOPE=only check /x/elsewhere only  # the override needs no matching line
PLASMA_MEMORY_SCOPE=only check /x/private ""      # and never stores a "-" folder

for f in "$HERE/session-brief.sh" "$HERE/harvest.sh"; do
  if grep -qE '^[[:space:]]*scope_for\(\)' "$f"; then echo "FAIL $f has its own scope_for"; fail=1; fi
  grep -q 'scope-map.sh' "$f" || { echo "FAIL $f does not use scope-map.sh"; fail=1; }
done
exit $fail
