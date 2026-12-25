#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# One planted fault per gate of ci.sh, each caught by that gate. A check that never fails on
# anything proves nothing, so this shows each one failing.
#
# Each fault goes into its own copy of the tracked tree, made a git repository of its own. A part
# of ci.sh must first pass on a clean copy; then, with the fault in, it must fail AND name the
# gate that the fault is for. The work tree this runs from is not touched.
#
#   bash ci.sh faults        (the preflight there names the tools needed)
#
# The end-to-end run has no planted fault here. SKIP_MSRV=1 leaves out the minimum-toolchain
# fault, and says so.
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
t="$(mktemp -d)"
trap 'rm -rf "$t"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid
export GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export LEAK_LINT_PRIVATE="$t/no-private-list"
# What a fault is made of is put together here, so that this file holds none of it.
second_licence="Apa""che-2.0"
planted_key="id AKI""AQQQQQQQQQQQQQQQQ"

n=0
bad=0
ok() { n=$((n + 1)); echo "faults: ok   $1"; }
no() {
  n=$((n + 1))
  bad=$((bad + 1))
  echo "faults: FAIL $1" >&2
  tail -n 30 "$t/out" | sed 's/^/     /' >&2
}

# fresh NAME: a copy of the tracked tree in $t/NAME, committed; leaves the shell inside it.
# The copies share one build directory. Their files take the time of the copy (tar -m), so that
# cargo rebuilds them and never reuses what an earlier copy built with a fault in it.
fresh() {
  local d="$t/$1"
  mkdir -p "$d"
  (cd "$root" && git ls-files -z | tar --null -T - -cf -) | tar -xmf - -C "$d"
  cd "$d" || exit 1
  git init -q --initial-branch=main . && git add -A && git commit -qm copy --no-verify || exit 1
}
save() { git add -A && git commit -qm planted --no-verify; }

# clean PART: the part passes with nothing planted. Without this a red run proves nothing.
clean() {
  fresh "clean-$1"
  if bash ci.sh "$1" >"$t/out" 2>&1; then ok "clean copy passes: $1"; else no "clean copy passes: $1"; fi
}

# caught NAME PART GATE [TEXT]: in the current copy, the part fails in that gate (and says TEXT).
caught() {
  local rc=0
  bash ci.sh "$2" >"$t/out" 2>&1 || rc=$?
  if [ "$rc" = 0 ]; then
    no "$1: passed with the fault in"
  elif ! grep -qF -- "ci: FAILED during $3" "$t/out"; then
    no "$1: failed, but not in the gate '$3' (rc $rc)"
  elif [ -n "${4:-}" ] && ! grep -qF -- "$4" "$t/out"; then
    no "$1: failed in '$3' without saying '$4'"
  else
    ok "$1 (caught in: $3)"
  fi
}

# ---- lint ----
clean lint

fresh publish; echo " " >>LICENSE; save
caught "an edited LICENSE" lint "publish checks"

fresh unsafe; printf '\npub fn planted_fault() {\n    unsafe {}\n}\n' >>service/src/lib.rs; save
caught "a new unsafe block" lint "unsafe sites"

fresh licence; printf '\nLicensed under %s.\n' "$second_licence" >>README.md; save
caught "a second licence named" lint "licence lint"

fresh feature; sed -i 's/::anything_else_is_refused/::no_test_of_this_name/' docs/FEATURES.md; save
caught "a feature row naming a test that is not there" lint "feature map" "no_test_of_this_name"

fresh manifest; printf '\n[lib]\nlicense = "AGPL-3.0-only"\n' >>store/Cargo.toml; save
caught "a licence key where cargo ignores it" lint "manifest licences"

fresh tag; git tag v9.9.9
caught "a version tag that does not match" lint "version tag"

fresh compiler; sed -i 's/^rust-version = .*/rust-version = "1.2.3"/' Cargo.toml; save
caught "two files that name two Rust versions" lint "one Rust version" "rust-version"

fresh release
sed -i 's/then bad "v\$version is already tagged here"; fi/then :; fi/' ci/release-check.sh; save
caught "a release check that no longer looks at tags" lint "release check"

fresh adr; sed -i 's/^status: accepted$/status: done/' docs/adr/0001-00-own-repository.yaml; save
caught "a decision record with a status that does not exist" lint "decision records"

fresh secret; printf '%s\n' "$planted_key" >planted.txt; save
caught "a planted key in the tree" lint "leak check" "planted.txt:1 KEY-API"

fresh history; printf '%s\n' "$planted_key" >planted.txt; save; git rm -q planted.txt; save
caught "a planted key removed again, still in history" lint "leak check" "planted.txt@"

fresh format; printf '\nfn  planted_fault( ) {}\n' >>store/src/main.rs; save
caught "unformatted code" lint "fmt"

fresh syntax; printf 'if true; then\n' >planted.sh; save
caught "a shell script that does not parse" lint "shell syntax"

fresh shellcheck; printf '#!/bin/sh\necho "$nothing_sets_this"\n' >planted.sh; save
caught "a shell script reading what nothing sets" lint "shell check" "SC2154"

# ---- the commit hook ----
fresh hook
git config core.hooksPath .githooks
printf '%s\n' "$planted_key" >planted.txt
git add planted.txt
if git commit -qm planted >"$t/out" 2>&1; then no "the commit hook let a key through"; else ok "the commit hook refuses a key"; fi

# ---- clippy, build, tests ----
clean clippy
fresh lintrule; printf '\npub fn planted_fault(flag: bool) -> bool {\n    flag == true\n}\n' >>store/src/main.rs; save
caught "a clippy finding" clippy "clippy" "bool_comparison"

clean build
fresh nobuild; printf '\n#[cfg(not(test))]\ncompile_error!("planted fault");\n' >>store/src/main.rs; save
caught "code that builds only for tests" build "build" "planted fault"

clean test
fresh failing; printf '\n#[test]\nfn planted_fault() {\n    assert_eq!(1, 2);\n}\n' >>store/tests/memory.rs; save
caught "a failing test" test "tests" "planted_fault"
fresh hookstall; sed -i 's/then return 2; fi$/then return 1; fi/' hooks/harvest.sh; save
caught "a hook that stops for good at a refused part" test "hook tests" "FAIL a refused part or a deleted one"

# ---- supply chain ----
clean supply
fresh denied
mkdir -p planted/src
printf '[package]\nname = "planted"\nversion = "0.1.0"\nedition = "2024"\nlicense = "GPL-2.0-only"\npublish = false\n' >planted/Cargo.toml
: >planted/src/lib.rs
sed -i 's/^\[dependencies\]$/&\nplanted = { path = "..\/planted" }/; t; s/^zeroize = "1"$/&\nplanted = { path = "..\/planted" }/' store/Cargo.toml
save
caught "a dependency under a licence that is not accepted" supply "supply chain: deny" "GPL-2.0"

fresh advisory
printf '\n[[package]]\nname = "time"\nversion = "0.1.43"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n' >>Cargo.lock
save
caught "a locked package with a known vulnerability" supply "supply chain: audit" "RUSTSEC-2020-0071"

# ---- static rules: report only, so "caught" is "listed" ----
if command -v semgrep >/dev/null 2>&1; then
  clean semgrep
  if grep -q '^finding .*planted_rule' "$t/out"; then no "the clean copy already lists the planted file"; fi
  fresh rules
  printf 'fn planted(work: &Path) -> PathBuf {\n    work.join(format!("v{}", std::process::id()))\n}\n' >store/src/planted_rule.rs
  save
  if bash ci.sh semgrep >"$t/out" 2>&1 && grep -q '^finding pid-in-path store/src/planted_rule.rs:' "$t/out"; then
    ok "a static rule lists the planted line"
  else
    no "a static rule lists the planted line"
  fi
else
  echo "faults: NOT RUN the static-rule fault (semgrep is not on this host)"
fi

# ---- the minimum toolchain ----
if [ "${SKIP_MSRV:-0}" = 1 ]; then
  echo "faults: NOT RUN the minimum-toolchain fault (SKIP_MSRV=1)"
else
  clean msrv
  fresh oldest
  msrv="$(sed -n 's/^rust-version = "\([0-9.]*\)".*/\1/p' Cargo.toml)"
  # The release line of it, as `rustc --version` begins: 1.2 for 1.2.3.
  line="$(printf %s "${msrv}" | cut -d. -f1,2)"
  cat >store/build.rs <<EOF
fn main() {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let out = std::process::Command::new(rustc).arg("--version").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(!said.starts_with("rustc ${line}."), "planted fault: the minimum toolchain built this");
}
EOF
  save
  caught "code the minimum toolchain cannot build" msrv "MSRV check" "planted fault"
fi

cd "$root" || exit 1
echo "faults: $((n - bad)) of $n passed"
[ "$bad" -eq 0 ] && [ "$n" -gt 0 ]
