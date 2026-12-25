#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
# The semgrep check: our own rules only, no registry rules, no network.
# usage: ci/semgrep-row.sh [RULES_DIR]   run from the checkout root; RULES_DIR holds rules/ and tests/ (default tools/semgrep)
# REPORT ONLY: findings are listed and do not fail it. It FAILS when its answer cannot be believed: no rule, a rule with no
# positive case in its fixture, a failed rule test, a scan exit other than 0, an unreadable report, any scan error, or no file
# scanned.
set -uo pipefail
R=${1:-tools/semgrep}
SEMGREP=${SEMGREP:-semgrep}
export SEMGREP_SEND_METRICS=off SEMGREP_ENABLE_VERSION_CHECK=0
fail() { echo "semgrep-row: FAIL: $*"; exit 1; }

rules=0
for f in "$R"/rules/*.yaml; do
  [ -f "$f" ] || continue
  n=${f##*/}; n=${n%.yaml}
  [ -f "$R/tests/$n.rs" ] || fail "rule $n has no fixture"
  grep -q "ruleid: $n\$" "$R/tests/$n.rs" || fail "rule $n has no 'ruleid:' case in its fixture"
  rules=$((rules + 1))
done
[ "$rules" -gt 0 ] || fail "no rules in $R/rules"
"$SEMGREP" --test --config "$R/rules" "$R/tests" || fail "the rule tests did not pass; nothing scanned"

j=$(mktemp) || fail "no temp file"
trap 'rm -f "$j"' EXIT
"$SEMGREP" scan --config "$R/rules" --metrics=off --disable-version-check --exclude tools/semgrep --exclude tests --json . >"$j"
rc=$?
[ "$rc" = 0 ] || fail "scan exit $rc"
# -s: an empty report is an empty list here; without it some jq versions answer 0 to -e on no input at all.
jq -es 'length == 1 and (.[0] | (.results | type) == "array" and (.errors | type) == "array" and (.paths.scanned | type) == "array")' "$j" >/dev/null 2>&1 ||
  fail "the report is missing or not the expected shape"
scanned=$(jq '.paths.scanned | length' "$j"); errors=$(jq '.errors | length' "$j"); found=$(jq '.results | length' "$j")
jq -r '.errors[] | "scan-error \(.level // "?") \(.path // "-"): \((.message // "") | split("\n")[0])"' "$j" | head -n 10 | cut -c1-200
jq -r '.results[] | "finding \(.check_id | split(".") | last) \(.path):\(.start.line)"' "$j" | LC_ALL=C sort | head -n 100 | cut -c1-200
echo "semgrep-row: rules=$rules scanned=$scanned findings=$found errors=$errors"
[ "$errors" = 0 ] || fail "scan errors"
[ "$scanned" -gt 0 ] || fail "NOT RUN: no file scanned"
echo "semgrep-row: ok (report only)"
