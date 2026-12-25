#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall. Adapted from plasma-core 99946d81, ci.sh, changed 2026-12.
#
# The checks a release must pass. The build service and public CI run exactly this.
#
#   bash ci.sh [lint|clippy|test|build|supply|faults|e2e|semgrep|msrv|all]     (default: all)
#
# Exit 0: every gate of the part passed. 70: a tool is missing and nothing was judged.
# 78: it passed with a gate skipped, which is not a release pass. Anything else: a gate failed.
set -Eeuo pipefail
cd "$(dirname "$0")"

# Every path out of this script ends in a verdict line: a missing line is a bad signal.
_gate="startup"
gate() { _gate="$*"; echo "ci: == $*"; }
# rc is set inside the trap itself.
# shellcheck disable=SC2154
trap 'rc=$?; echo "ci: FAILED during ${_gate} (exit ${rc})" >&2; exit "${rc}"' ERR

part="${1:-all}"
case "${part}" in
  lint | clippy | test | build | supply | faults | e2e | semgrep | msrv | all) ;;
  *) echo "usage: ci.sh [lint|clippy|test|build|supply|faults|e2e|semgrep|msrv|all]" >&2; exit 2 ;;
esac
skipped=""

# ---- preflight ---------------------------------------------------------------------------------
# AN INCOMPLETE ENVIRONMENT IS NOT A FAILED GATE, and it exits 70 to say so. Every missing tool
# of the part is reported at once, before any gate runs.
missing=()
need() { command -v "$1" >/dev/null 2>&1 || missing+=("$1 ($2)"); }
need_cargo() { cargo "$1" --version >/dev/null 2>&1 || missing+=("cargo $1 ($2)"); }
need_wasm() {
  [ -d "$(rustc --print sysroot 2>/dev/null)/lib/rustlib/wasm32-wasip2/lib" ] \
    || missing+=("the wasm32-wasip2 std (rustup target add wasm32-wasip2)")
}
# The store links the system's OpenSSL and its tests need the OpenSSL FIPS Provider 3.5.9. A
# machine that keeps it under its own prefix names a file to source (PM_FIPS_ENV); ci/fips-provider.sh
# makes one. The tests read the same path from MEMSTORE_FIPS_ENV.
need_fips() {
  local f="${PM_FIPS_ENV:-/work/cargo/registry/openssl-3.5.9/env.sh}"
  if [ -r "${f}" ]; then
    set +u
    # shellcheck source=/dev/null
    . "${f}" || missing+=("the OpenSSL FIPS Provider 3.5.9 (${f} failed)")
    set -u
    export MEMSTORE_FIPS_ENV="${f}" PM_FIPS_ENV="${f}"
  else
    missing+=("the OpenSSL FIPS Provider 3.5.9 (PM_FIPS_ENV names no readable file; see ci/fips-provider.sh)")
  fi
}
msrv="$(sed -n 's/^rust-version = "\([0-9.]*\)".*/\1/p' Cargo.toml)"
runs() { [ "${part}" = "$1" ] || [ "${part}" = all ]; }

if runs lint || runs faults; then
  need git "any recent version"
  need perl "the unsafe-site count"
  need shellcheck "every tracked shell script"
  python3 -I -c 'import tomllib' >/dev/null 2>&1 || missing+=("python3 >= 3.11 (tomllib)")
  need_cargo fmt "rustup component add rustfmt"
fi
if runs clippy || runs faults; then
  need_cargo clippy "rustup component add clippy"
fi
if runs clippy || runs test || runs build || runs faults || runs e2e; then
  need_wasm
  need_fips
elif runs msrv; then
  need_fips
fi
if runs test || runs faults; then
  need jq "the session hooks and their tests"
  need python3 "the hook tests"
  need awk "the session hooks"
  need iconv "the brief cap"
fi
if runs supply || runs faults; then
  need_cargo deny "cargo install cargo-deny"
  need_cargo audit "cargo install cargo-audit"
fi
if runs semgrep; then   # faults without semgrep says NOT RUN for its static-rule fault
  need semgrep "pip install semgrep==1.188.0"
  need jq "reads the report"
fi
if runs e2e; then
  need spin "Spin 4"
  need python3 "the stand-in model"
  need curl "the calls"
  need jq "reads the answers"
  need openssl "the keys"
  need setsid "stops the service with its children"
fi
if runs msrv && [ "${SKIP_MSRV:-0}" != 1 ]; then
  rustup run "${msrv}" rustc --version >/dev/null 2>&1 \
    || missing+=("the ${msrv} toolchain (rustup toolchain install ${msrv}, or SKIP_MSRV=1 to skip it, loudly)")
fi
if [ "${#missing[@]}" -gt 0 ]; then
  echo "ci: ENVIRONMENT INCOMPLETE -- no gate was run, nothing was judged." >&2
  printf '  missing: %s\n' "${missing[@]}" >&2
  echo "ci: NOT RUN (exit 70)" >&2
  exit 70
fi
# The log of every run says which compiler judged it (rust-toolchain.toml names it).
if command -v rustc >/dev/null 2>&1; then
  echo "ci: $(rustc --version)"
fi

# PM_ADVISORY_DB: with it the two supply checks run with no network. It is either the advisory
# git clone itself, already under the name cargo-deny gives it, or a directory holding
# advisory-db/ (that clone) and deny-db-name (that name).
advisories=""
if { runs supply || runs faults; } && [ -n "${PM_ADVISORY_DB:-}" ]; then
  if [ -d "${PM_ADVISORY_DB}/.git" ]; then
    advisories="${PM_ADVISORY_DB}"
  else
    advisories="${HOME}/.cargo/advisory-db/$(cat "${PM_ADVISORY_DB}/deny-db-name")"
    if [ ! -d "${advisories}" ]; then
      mkdir -p "${HOME}/.cargo/advisory-db"
      cp -r "${PM_ADVISORY_DB}/advisory-db" "${advisories}"
    fi
  fi
  export PM_ADVISORIES="${advisories}"
fi

# ---- the parts ---------------------------------------------------------------------------------
lint() {
  gate "publish checks (ci/publish-checks.sh)"
  # Licence, NOTICE, and no team-only tree or call. The suite first mutates a copy of the checks
  # and must go red.
  ci/publish-checks-test.sh
  ci/publish-checks.sh

  gate "unsafe sites (ci/unsafe-sites.sh)"
  # Every `unsafe` in the tree is listed with its count in ci/unsafe-sites.txt.
  ci/unsafe-sites.sh

  gate "licence lint (ci/lint-licence.sh)"
  ci/lint-licence-test.sh
  ci/lint-licence.sh

  gate "feature map (docs/FEATURES.md)"
  python3 -I -m unittest discover -s tools/features -t tools/features
  python3 -I tools/features/check.py

  gate "manifest licences"
  # A PARSE, not a grep: a license key in the wrong table is ignored by cargo and found by grep.
  git ls-files '*Cargo.toml' | python3 -I -c '
import sys, tomllib, pathlib
paths = [l.strip() for l in sys.stdin if l.strip()]
if not paths:
    print("ci: no Cargo.toml is tracked, so this gate just checked nothing", file=sys.stderr)
    raise SystemExit(1)
root = tomllib.loads(pathlib.Path("Cargo.toml").read_text())
ws_lic = (root.get("workspace") or {}).get("package", {}).get("license")
bad = []
for p in paths:
    d = tomllib.loads(pathlib.Path(p).read_text())
    pkg = d.get("package") or {}
    lic = pkg.get("license")
    if isinstance(lic, dict):
        lic = ws_lic if lic.get("workspace") is True else None
        if lic is None:
            bad.append(f"{p}: license.workspace = true but the root declares no [workspace.package] license")
            continue
    if lic is None and not pkg:
        lic = (d.get("workspace") or {}).get("package", {}).get("license")
    if lic != "AGPL-3.0-only":
        bad.append(f"{p}: [package] license is {lic!r}, want \x27AGPL-3.0-only\x27")
    for k, v in d.items():
        if k in ("package", "workspace"):
            continue
        items = v if isinstance(v, list) else [v]
        for i, e in enumerate(items):
            if isinstance(e, dict) and "license" in e:
                bad.append(f"{p}: a license key in [{k}] (index {i}) -- cargo IGNORES it there")
for b in bad:
    print("ci: " + b, file=sys.stderr)
print(f"licence: {len(paths)} manifest(s) parsed, {len(bad)} wrong")
raise SystemExit(1 if bad else 0)
' || { echo "ci: a crate manifest does not declare AGPL-3.0-only where cargo reads it" >&2; false; }

  gate "one Rust version"
  # Two files name it: rustup reads the one, cargo the other.
  pin="$(sed -n 's/^channel = "\([0-9.]*\)".*/\1/p' rust-toolchain.toml)"
  [ "${pin}" = "${msrv}" ] \
    || { echo "ci: rust-toolchain.toml names ${pin:-nothing}, rust-version in Cargo.toml says ${msrv}" >&2; false; }

  gate "version tag"
  # A tagged build must carry the version its tag names.
  ws_version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\([^"]*\)".*/\1/p' Cargo.toml)"
  [ -n "${ws_version}" ] || { echo "ci: no workspace version in Cargo.toml" >&2; false; }
  for t in $(git tag --points-at HEAD 'v*' 2>/dev/null); do
    [ "${t}" = "v${ws_version}" ] || { echo "ci: tag ${t} does not match Cargo.toml version ${ws_version}" >&2; false; }
  done

  gate "release check (ci/release-check.sh)"
  # The check runs at publication, against the remote published to. Here only its tests run.
  ci/release-check-test.sh

  gate "decision records (tools/adr-validate.py)"
  tests/test-adr-validate.sh
  python3 -I tools/adr-validate.py docs/adr

  gate "leak check (tools/leak-lint)"
  tests/test-leak-lint.sh
  python3 -I tools/leak-lint --tree HEAD
  # A build service clones shallow, where the history cannot be read. One part alone says so;
  # `all`, which a release runs (RELEASING.md), still fails there.
  if [ "${part}" != all ] && [ "$(git rev-parse --is-shallow-repository)" != false ]; then
    echo "lint: NOT RUN the history leak check (shallow clone on this host)"
  else
    python3 -I tools/leak-lint --history HEAD
  fi

  gate "fmt"
  cargo fmt --all -- --check

  gate "shell syntax"
  # One per call: `bash -n a b` checks only `a`.
  git ls-files -z '*.sh' '.githooks/*' | xargs -0 -n1 bash -n

  gate "shell check"
  git ls-files -z '*.sh' '.githooks/*' | xargs -0 shellcheck --severity=warning
}

clippy() {
  gate "clippy"
  cargo clippy --workspace --all-targets --locked -- -D warnings
  gate "clippy: the service as it ships"
  cargo clippy -p plasma-memory --lib --target wasm32-wasip2 --locked -- -D warnings
}

tests() {
  gate "tests"
  cargo test --workspace --locked
  gate "hook tests (hooks/test-*.sh)"
  # The session hooks: nothing lost, nothing kept out is sent. A stand-in answers for the service.
  local t
  for t in hooks/test-*.sh; do
    echo "ci: ${t}"
    bash "${t}"
  done
}

build() {
  gate "build: every binary, no dev-dependency feature unification"
  cargo build --workspace --bins --locked
  gate "build: the service"
  cargo build -p plasma-memory --target wasm32-wasip2 --release --locked
}

supply() {
  gate "supply chain: audit"
  # First, so that it reads the lock file as committed. RUSTSEC-2026-0543: chrono (unmaintained, no
  # fixed version), only through spin-sdk. Recorded in deny.toml, review date 2027-01-31.
  if [ -n "${advisories}" ]; then
    cargo audit --db "${advisories}" --no-fetch --stale --deny warnings --ignore RUSTSEC-2026-0543
  else
    cargo audit --deny warnings --ignore RUSTSEC-2026-0543
  fi
  gate "supply chain: deny"
  if [ -n "${advisories}" ]; then cargo deny --offline check; else cargo deny check; fi
}

faults() {
  gate "planted faults (tests/faults.sh)"
  bash tests/faults.sh
}

e2e() {
  gate "end to end (e2e/run.sh)"
  bash e2e/run.sh
}

semgrep_rules() {
  gate "static rules (ci/semgrep-row.sh, report only)"
  bash ci/semgrep-row.sh tools/semgrep
}

msrv_check() {
  gate "MSRV check"
  if [ "${SKIP_MSRV:-0}" = 1 ]; then
    echo "ci: SKIPPED the ${msrv} check (SKIP_MSRV=1): the minimum version was NOT judged" >&2
    skipped+=" msrv"
  else
    cargo "+${msrv}" check --workspace --all-targets --locked
  fi
}

case "${part}" in
  lint) lint ;;
  clippy) clippy ;;
  test) tests ;;
  build) build ;;
  supply) supply ;;
  faults) faults ;;
  e2e) e2e ;;
  semgrep) semgrep_rules ;;
  msrv) msrv_check ;;
  all) lint; clippy; build; tests; supply; msrv_check; semgrep_rules; faults; e2e ;;
esac

if [ -n "${skipped}" ]; then
  echo "ci: ok, with gates SKIPPED:${skipped} -- not a release pass" >&2
  echo "ci: ok (${part}, SKIPPED:${skipped})"
  # A skipped gate is not a pass: exit 78, so a caller that reads only the exit code cannot
  # take this run for a release pass.
  exit 78
fi
echo "ci: ok (${part})"
