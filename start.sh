#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# plasma-memory on this computer: the store and the service, both on 127.0.0.1.
#
#   ci/fips-provider.sh .plasma-memory/fips   once: the OpenSSL FIPS provider
#   ./start.sh make                           once: build, keys, first caller, store file
#   ./start.sh run [spin up options]          both, until Ctrl-C
#
# Needs cargo with the wasm32-wasip2 target, spin, openssl, curl and sha256sum. Vectors come
# from an Ollama server on 127.0.0.1:11434; without one, a search goes by words.
#
# The keys are kept in .plasma-memory/ and the callers, scopes and rights in config/; git
# ignores all of them. The store's key opens the file: without it the records are gone, so
# keep a copy somewhere else.
#
# PM_STATE, PM_STORE_PORT, PM_PORT and PM_FIPS_ENV move the folder, the two ports and the
# provider.
set -euo pipefail
root="$(cd "$(dirname "$0")" && pwd -P)"
cd "$root"
state="${PM_STATE:-$root/.plasma-memory}"
store_port="${PM_STORE_PORT:-8080}"
port="${PM_PORT:-3000}"
target="${CARGO_TARGET_DIR:-$root/target}"
fips_env="${PM_FIPS_ENV:-$state/fips/env.sh}"

die() {
  echo "start: $1" >&2
  exit 1
}
need() {
  local tool
  for tool in "$@"; do command -v "$tool" >/dev/null 2>&1 || die "needs $tool on the PATH"; done
}

# For the store and its build only, so call it inside ( ): the provider's settings stay out of
# the other programs.
use_provider() {
  [ -f "$fips_env" ] || die "no provider at $fips_env (run: ci/fips-provider.sh $state/fips)"
  # shellcheck source=/dev/null
  . "$fips_env"
  export MEMSTORE_DB="$state/memory.db" MEMSTORE_KEY_FILE="$state/store-key"
  export MEMSTORE_TOKEN_FILE="$state/store-token" MEMSTORE_LISTEN="127.0.0.1:$store_port"
}

build() {
  need cargo
  cargo fetch --locked
  (
    use_provider
    cargo build --release --locked -p plasma-memory-store
  )
  cargo build --release --locked --target wasm32-wasip2 -p plasma-memory
  # spin.toml names the component under ./target.
  if [ "$target" != "$root/target" ]; then
    mkdir -p "$root/target/wasm32-wasip2/release"
    cp "$target/wasm32-wasip2/release/plasma_memory.wasm" "$root/target/wasm32-wasip2/release/"
  fi
}

make_new() {
  need openssl sha256sum
  local file
  for file in "$state/store-key" "$state/store-token" "$state/memory.db" config/callers; do
    [ ! -e "$file" ] || die "$file is there already; nothing changed"
  done
  build
  umask 077
  mkdir -p "$state"
  openssl rand -hex 80 >"$state/store-key"
  openssl rand -hex 32 >"$state/store-token"
  openssl rand -hex 32 >"$state/caller-token"
  # The service knows a caller by the SHA-256 of its token, never by the token.
  printf 'me|%s\n' "$(tr -d '\n' <"$state/caller-token" | sha256sum | cut -d ' ' -f 1)" >config/callers
  [ -e config/scopes ] || cp config/scopes.example config/scopes
  [ -e config/rights.rows ] || cp config/rights.rows.example config/rights.rows
  printf '[sqlite_database.memory]\ntype = "libsql"\nurl = "http://127.0.0.1:%s"\ntoken = "%s"\n' \
    "$store_port" "$(tr -d '\n' <"$state/store-token")" >"$state/runtime.toml"
  (
    use_provider
    "$target/release/plasma-memory-store" make
  )
  echo "start: made. The caller 'me' has its token in $state/caller-token."
}

run() {
  need spin curl
  [ -f "$state/runtime.toml" ] || die "nothing made yet (run: ./start.sh make)"
  # exec, so that the process id below is the store's own.
  (
    use_provider
    exec "$target/release/plasma-memory-store"
  ) &
  local store=$! i
  # A stop waits for what it stops: the store holds its port until it has closed its file, and
  # a start that follows at once must find the port free.
  # shellcheck disable=SC2064 # the store's process id is wanted now, not at exit
  trap "kill $store 2>/dev/null || true; wait $store 2>/dev/null || true" EXIT
  for i in $(seq 1 100); do
    kill -0 "$store" 2>/dev/null || die "the store did not start"
    if curl -fsS -o /dev/null "http://127.0.0.1:$store_port/health" 2>/dev/null; then break; fi
    [ "$i" -lt 100 ] || die "the store did not answer on port $store_port"
    sleep 0.1
  done
  spin up --runtime-config-file "$state/runtime.toml" --direct-mounts --listen "127.0.0.1:$port" "$@" &
  local service=$!
  # shellcheck disable=SC2064 # both process ids are wanted now
  trap "kill $service $store 2>/dev/null || true; wait $service $store 2>/dev/null || true" EXIT
  trap 'exit 130' INT TERM
  wait "$service"
}

case "${1:-}" in
  make) make_new ;;
  run)
    shift
    run "$@"
    ;;
  *)
    echo "usage: ./start.sh make | run [spin up options]" >&2
    exit 2
    ;;
esac
