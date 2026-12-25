#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
# Once, before the first `docker compose up`: the store's key and token, the first caller 'me',
# and the service's runtime configuration. It changes nothing if any of them is there already.
#
# The secrets are in deploy/state/, a folder only you can open. The files in it are readable,
# because the two containers run as their own user and each is given only its own files.
# The store's key opens the file: without it the records are gone, so keep a copy elsewhere.
set -euo pipefail
cd "$(dirname "$0")/.."
state=deploy/state
for tool in openssl sha256sum; do
  command -v "$tool" >/dev/null 2>&1 || { echo "compose-setup: needs $tool" >&2; exit 1; }
done
for file in "$state/store-key" "$state/store-token" "$state/runtime.toml" config/callers; do
  [ ! -e "$file" ] || { echo "compose-setup: $file is there already; nothing changed" >&2; exit 1; }
done
mkdir -p "$state"
chmod 700 "$state"
# The containers run as other users and must read these two files. The folder above, which only
# you can enter, is what keeps them from the other users of this computer.
umask 022
openssl rand -hex 80 >"$state/store-key"
openssl rand -hex 32 >"$state/store-token"
(umask 077 && openssl rand -hex 32 >"$state/caller-token")
printf '[sqlite_database.memory]\ntype = "libsql"\nurl = "http://store:8080"\ntoken = "%s"\n' \
  "$(tr -d '\n' <"$state/store-token")" >"$state/runtime.toml"
# The service knows a caller by the SHA-256 of its token, never by the token.
printf 'me|%s\n' "$(tr -d '\n' <"$state/caller-token" | sha256sum | cut -d ' ' -f 1)" >config/callers
[ -e config/scopes ] || cp config/scopes.example config/scopes
[ -e config/rights.rows ] || cp config/rights.rows.example config/rights.rows
echo "compose-setup: done. The caller 'me' has its token in $state/caller-token."
