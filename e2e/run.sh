#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# End to end: the quick start as a user runs it (./start.sh make, then run), with a stand-in for
# the model, and calls made over HTTP. Every record is made up. It works on a copy of the
# tracked tree, so your own config/ and .plasma-memory/ are not read or touched.
#
#   bash e2e/run.sh        needs what start.sh needs, and python3, curl, jq and setsid
#
# E2E_STORE_PORT, E2E_PORT and E2E_MODEL_PORT move the three ports.
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
t="$(mktemp -d)"
store_port="${E2E_STORE_PORT:-18080}"
port="${E2E_PORT:-13000}"
model_port="${E2E_MODEL_PORT:-11535}"
url="http://127.0.0.1:$port/mcp"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
export PM_STATE="$t/state" PM_STORE_PORT="$store_port" PM_PORT="$port"
export PM_FIPS_ENV="${PM_FIPS_ENV:-${MEMSTORE_FIPS_ENV:-$root/.plasma-memory/fips/env.sh}}"

service=""
model=""
stop_service() {
  [ -n "$service" ] || return 0
  kill -TERM -- "-$service" 2>/dev/null || true
  wait "$service" 2>/dev/null || true
  service=""
}
end() {
  stop_service
  [ -z "$model" ] || kill "$model" 2>/dev/null || true
  rm -rf "$t"
}
trap end EXIT

die() {
  echo "e2e: $1" >&2
  [ ! -f "$t/service.log" ] || tail -n 30 "$t/service.log" >&2
  exit 1
}

n=0
bad=0
ok() { # NAME PATTERN TEXT
  n=$((n + 1))
  if grep -qE -- "$2" <<<"$3"; then
    echo "e2e: ok   $1"
  else
    bad=$((bad + 1))
    echo "e2e: FAIL $1 :: $3" >&2
  fi
}
no() { # NAME PATTERN TEXT: the pattern is not in the text
  n=$((n + 1))
  if grep -qE -- "$2" <<<"$3"; then
    bad=$((bad + 1))
    echo "e2e: FAIL $1 :: $3" >&2
  else
    echo "e2e: ok   $1"
  fi
}

# ---- a copy of the tree, made as a user makes it ----
mkdir -p "$t/app"
(cd "$root" && git ls-files -z | tar --null -T - -cf -) | tar -xf - -C "$t/app" || die "the tree could not be copied"
cd "$t/app" || die "no copy"
# A scope that is shut, beside the example's.
cp config/scopes.example config/scopes
printf 'shut closed\n' >>config/scopes
./start.sh make >"$t/make.log" 2>&1 || { tail -n 30 "$t/make.log" >&2; die "./start.sh make failed"; }
token="$(cat "$PM_STATE/caller-token")"
# A second caller that only reads.
other="$(openssl rand -hex 32)"
printf 'ada|%s\n' "$(printf '%s' "$other" | sha256sum | cut -d ' ' -f 1)" >>config/callers
printf 'allow|ada|/memory/**|GET||no\n' >>config/rights.rows

python3 -I "$t/app/e2e/stub_embed.py" "$model_port" &
model=$!

start_service() {
  setsid ./start.sh run --variable "embed_url=http://127.0.0.1:$model_port" >>"$t/service.log" 2>&1 &
  service=$!
  for _ in $(seq 1 150); do
    kill -0 "$service" 2>/dev/null || die "the service did not start"
    [ "$(status "")" != 401 ] || return 0
    sleep 0.2
  done
  die "the service did not answer on port $port"
}
status() { # TOKEN: the HTTP status of a call with it
  curl -s -o /dev/null -w '%{http_code}' -X POST "$url" -H "Authorization: Bearer $1" -d '{}'
}
rpc() { # TOKEN METHOD PARAMS
  curl -s -X POST "$url" -H "Authorization: Bearer $1" -H 'content-type: application/json' \
    -d "$(jq -nc --arg m "$2" --argjson p "$3" '{jsonrpc:"2.0",id:1,method:$m,params:$p}')" | tee "$t/last"
}
call_as() { # TOKEN TOOL ARGUMENTS: the text of the answer, or ERROR: the message
  rpc "$1" tools/call "$(jq -nc --arg n "$2" --argjson a "$3" '{name:$n,arguments:$a}')" \
    | jq -r '.result.content[0].text // ("ERROR: " + .error.message)'
}
call() { call_as "$token" "$@"; }
key() { jq -r '.result.structuredContent.key // empty' "$t/last"; }

start_service

# ---- the door ----
ok "no token is refused" '^401$' "$(status "")"
ok "a wrong token is refused" '^401$' "$(status "${token}x")"
ok "the server names itself" '"name":"plasma-memory"' "$(rpc "$token" initialize '{}')"
ok "the tools are listed" 'memory_recall' "$(rpc "$token" tools/list '{}')"

# ---- save and find ----
r="$(call memory_remember '{"scope":"notes","entity_type":"decision","text":"the greenhouse vents open at noon marker-quince","rationale":"the plants wilt later in the day"}')"
ok "a decision is saved" '^stored' "$r"
first="$(key)"
ok "it has a key" '^mem:notes:' "$first"
r="$(call memory_recall '{"scope":"notes","query":"when do the greenhouse vents open"}')"
ok "a recall finds it" 'vents open at noon' "$r"
no "the model was asked" 'words only' "$r"
r="$(call memory_remember '{"scope":"notes","entity_type":"current_state","text":"the kettle stands on the left shelf","subject":"kettle","relation":"place"}')"
ok "a keyed fact is saved" 'keyed=' "$r"
r="$(call memory_remember '{"scope":"notes","entity_type":"current_state","text":"the kettle stands on the window sill","subject":"kettle","relation":"place"}')"
ok "the same key replaces it" 'superseded=1' "$r"
r="$(call memory_session_brief '{"scope":"notes"}')"
ok "the brief has the new fact" 'window sill' "$r"
no "the brief has not the old one" 'left shelf' "$r"

# ---- what is refused ----
made_up="AKI""AQQQQQQQQQQQQQQQQ"
r="$(call memory_remember "{\"scope\":\"notes\",\"entity_type\":\"component\",\"text\":\"the key is $made_up\"}")"
ok "a text that looks like a secret is refused" 'looks like a secret' "$r"
ok "a reader reads" 'vents open at noon' "$(call_as "$other" memory_recall '{"scope":"notes","query":"greenhouse vents"}')"
r="$(call_as "$other" memory_remember '{"scope":"notes","entity_type":"component","text":"a reader writes"}')"
ok "a reader cannot save" 'no rights row' "$r"
r="$(call_as "$other" memory_delete "{\"scope\":\"notes\",\"key\":\"$first\"}")"
ok "a reader cannot delete" 'no rights row' "$r"
ok "a shut scope takes nothing" '^ERROR' "$(call memory_remember '{"scope":"shut","entity_type":"component","text":"into a shut scope"}')"
ok "an unknown scope takes nothing" '^ERROR' "$(call memory_remember '{"scope":"nowhere","entity_type":"component","text":"into no scope"}')"

# ---- delete, bring back, purge ----
ok "a delete" '^deleted' "$(call memory_delete "{\"scope\":\"notes\",\"key\":\"$first\"}")"
no "a deleted record is not found" 'marker-quince' "$(call memory_recall '{"scope":"notes","query":"greenhouse vents"}')"
ok "it is brought back" '^brought back' "$(call memory_restore "{\"scope\":\"notes\",\"key\":\"$first\"}")"
ok "and found again" 'vents open at noon' "$(call memory_recall '{"scope":"notes","query":"greenhouse vents"}')"

# ---- it is still there after a restart, and not readable on the disk ----
# A stop returns only when the store and the service are gone, so the next start finds both
# ports free. It is asked many times over. The first time a connection that says nothing is
# held open: the store waits some seconds for it before it leaves, so a stop that did not
# wait for the store shows at once.
listening() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }
restarts=20
for i in $(seq 1 "$restarts"); do
  [ "$i" -ne 1 ] || exec 9<>"/dev/tcp/127.0.0.1/$store_port" || die "no connection to the store"
  stop_service
  [ "$i" -ne 1 ] || exec 9>&-
  left=""
  ! listening "$store_port" || left="$left store"
  ! listening "$port" || left="$left service"
  ok "restart $i of $restarts: nothing listens after the stop" '^$' "$left"
  start_service
  ok "restart $i of $restarts: the record is there" 'vents open at noon' "$(call memory_recall '{"scope":"notes","query":"greenhouse vents"}')"
done
if cat "$PM_STATE"/memory.db* | grep -aq 'marker-quince'; then r=readable; else r=sealed; fi
ok "the file on disk holds no readable text" '^sealed$' "$r"

r="$(call memory_purge "{\"scope\":\"notes\",\"key\":\"$first\",\"reason\":\"\"}")"
ok "a purge without a reason is refused" 'needs a reason' "$r"
ok "a purge of a live record is refused" 'the record is live' "$(call memory_purge "{\"scope\":\"notes\",\"key\":\"$first\",\"reason\":\"end of the test\"}")"
ok "it is deleted again" '^deleted' "$(call memory_delete "{\"scope\":\"notes\",\"key\":\"$first\"}")"
ok "a purge with one" '^purged' "$(call memory_purge "{\"scope\":\"notes\",\"key\":\"$first\",\"reason\":\"end of the test\"}")"
no "a purged record cannot be brought back" '^brought back' "$(call memory_restore "{\"scope\":\"notes\",\"key\":\"$first\"}")"
ok "the counts answer" 'notes' "$(call memory_stats '{"scope":"notes"}')"

echo "e2e: $((n - bad)) of $n passed"
[ "$bad" -eq 0 ] && [ "$n" -gt 0 ]
