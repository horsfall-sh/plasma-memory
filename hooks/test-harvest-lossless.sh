#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# harvest.sh is LOSSLESS at real sizes. Nothing is clipped, nothing is skipped, a bad line
# is set aside and counted, an over-cap turn is carried, a line over the cap is decoded and split
# like any turn (never sent raw). Uses a stub curl that saves every request body, then checks the bodies.
# Needs bash, jq, awk, python3. Writes only under a mktemp dir. Meant for the build service.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
mkdir -p "$T/bin" "$T/home/.claude/projects/p" "$T/b"
cat > "$T/bin/curl" <<'C'
#!/bin/sh
n=$(ls "$HARVEST_TEST_BODIES" | wc -l)
cat > "$HARVEST_TEST_BODIES/$(printf %06d "$n").json"
echo "episode stored — scope=test"
C
chmod +x "$T/bin/curl"
export HOME="$T/home" PATH="$T/bin:$PATH" PLASMA_MEMORY_TOKEN=t PLASMA_MEMORY_SCOPE=test HARVEST_TEST_BODIES="$T/b"
ST="$T/home/.claude/plasma-memory-state"; P="$T/home/.claude/projects/p"; fail=0
ok() { echo "PASS $1"; }; bad() { echo "FAIL $1"; fail=1; }
run() { printf '{"transcript_path":"%s","session_id":"s","cwd":"%s"}' "$1" "${3:-/x}" | HARVEST_FOREGROUND=1 HARVEST_MAX_BYTES="$2" bash "$HERE/harvest.sh"; }
drain() { local f="$1" cap="$2"; for _ in $(seq 1 "${3:-60}"); do run "$f" "$cap"; done; }
reset() { rm -f "$T"/b/*.json; }
# check.py <expect-file|-> : reassemble the bodies in order, print stats as k=v lines
cat > "$T/check.py" <<'PY'
import json, glob, re, sys
bodies = sorted(glob.glob(sys.argv[1] + "/*.json"))
texts, biggest = [], 0
for b in bodies:
    raw = open(b, "rb").read(); biggest = max(biggest, len(raw))
    t = json.loads(raw)["params"]["arguments"]["text"]
    texts.append(t)
joined = "\n".join(texts)
print("n=%d" % len(texts)); print("biggest=%d" % biggest)
print("maxchars=%d" % max([len(t) for t in texts] or [0]))
for tok in sys.argv[2:]:
    print("has_%s=%d" % (re.sub(r'\W', '_', tok), 1 if tok in joined else 0))
PY
get() { grep "^$2=" <<<"$1" | cut -d= -f2; }
# tokens: unique numbered markers so a lost byte range is visible
mk() { python3 -I - "$@" <<'PY'
import sys
n = int(sys.argv[1]); print(" ".join("T%07d" % i for i in range(n)))
PY
}

# 1. one 2 MiB assistant text in a normal-size file: every marker survives, split in parts under the 1 MiB body limit
F="$P/big-text.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
words = " ".join("T%07d" % i for i in range(260000))        # ~2.1 MB
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"first prompt"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":words}]}}]
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
drain "$F" 16777216 3
r=$(python3 -I "$T/check.py" "$T/b" T0000000 T0130000 T0259999)
[ "$(get "$r" n)" -ge 21 ] && ok "2 MB turn split in $(get "$r" n) parts" || bad "2 MB turn parts: $(get "$r" n)"
[ "$(get "$r" has_T0000000)$(get "$r" has_T0130000)$(get "$r" has_T0259999)" = 111 ] && ok "first, middle and last markers all present (no clipping)" || bad "markers lost: $r"
[ "$(get "$r" biggest)" -lt 1048576 ] && ok "every body under the 1 MiB store limit" || bad "body over 1 MiB: $(get "$r" biggest)"
[ "$(get "$r" maxchars)" -le 100020 ] && ok "no part over HARVEST_PART_CHARS" || bad "part too long: $(get "$r" maxchars)"
c=$(ls "$T/b" | wc -l); drain "$F" 16777216 2; [ "$(ls "$T/b" | wc -l)" = "$c" ] && ok "re-run sends nothing" || bad "re-run sent more"

# 2. an over-cap TURN of 40 MB made of 1 MB tool lines, default 16 MiB cap: carried, every tool call and the final text arrive
F="$P/long-turn.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"long turn prompt"}}]
for i in range(40):
    rows.append({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"echo K%03d-" % i + "x"*1000000}}]}})
    rows.append({"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}})
rows.append({"type":"assistant","message":{"content":[{"type":"text","text":"FINAL-ANSWER-MARK"}]}})
rows.append({"type":"user","timestamp":"2026-12-14T00:01:00Z","message":{"content":"next prompt after the long turn"}})
rows.append({"type":"assistant","message":{"content":[{"type":"text","text":"NEXT-TURN-ANSWER"}]}})
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
drain "$F" 16777216 10
r=$(python3 -I "$T/check.py" "$T/b" K000 K020 K039 FINAL-ANSWER-MARK NEXT-TURN-ANSWER)
[ "$(get "$r" has_K000)$(get "$r" has_K020)$(get "$r" has_K039)" = 111 ] && ok "40 MB turn: first, middle, last tool call all delivered (carried, not cut)" || bad "40 MB turn lost calls: $r"
[ "$(get "$r" has_FINAL_ANSWER_MARK)$(get "$r" has_NEXT_TURN_ANSWER)" = 11 ] && ok "40 MB turn: its final text and the next turn both delivered" || bad "final/next lost: $r"
[ "$(get "$r" biggest)" -lt 1048576 ] && ok "long turn: every body under 1 MiB" || bad "long turn body over 1 MiB"
[ "$(cat "$ST"/long-turn.jsonl*.off)" -eq "$(wc -c < "$F")" ] && ok "long turn: offset reached end of file" || bad "long turn: offset short"

# 3. ONE 6 MB line with cap 1 MiB: read whole and decoded, never skipped; a secret and a PEM block inside it are redacted
F="$P/one-line.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
body = " ".join("T%07d" % i for i in range(600000))
mid = len(body) // 2
secret = " sk-" + "A1b2C3d4" * 5 + " "
kind = "RSA PRIVATE" + " KEY-----\n"
pem = "\n-----BEGIN " + kind + "MIIEowIBAAKCAQEA" * 100 + "\n-----END " + kind
body = body[:mid] + secret + pem + body[mid:]
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"p"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":body}]}},
        {"type":"user","timestamp":"2026-12-14T00:02:00Z","message":{"content":"after the huge line"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"AFTER-HUGE-OK"}]}}]
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
drain "$F" 1048576 12
r=$(python3 -I "$T/check.py" "$T/b" T0000000 T0300000 T0599999 sk-A1b2C3d4 MIIEowIBAAKCAQEA AFTER-HUGE-OK)
[ "$(get "$r" has_T0000000)$(get "$r" has_T0300000)$(get "$r" has_T0599999)" = 111 ] && ok "6 MB line: first, middle, last markers delivered" || bad "6 MB line lost bytes: $r"
[ "$(get "$r" has_sk_A1b2C3d4)$(get "$r" has_MIIEowIBAAKCAQEA)" = 00 ] && ok "6 MB line: token and PEM key redacted in every part" || bad "secret leaked from a part: $r"
[ "$(get "$r" has_AFTER_HUGE_OK)" = 1 ] && ok "turn after the huge line delivered" || bad "turn after the huge line lost"
[ "$(get "$r" biggest)" -lt 1048576 ] && ok "parts under the 1 MiB store limit" || bad "raw part body over 1 MiB"

# 3b. a 3 MB tool_result line over the cap is NOT sent (the normal path never sends tool output); the turn after it is
F="$P/toolres.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"p3b"}},
        {"type":"user","timestamp":"2026-12-14T00:00:30Z","message":{"content":[{"type":"tool_result","tool_use_id":"x","content":"TOOLRES-BODY " + "x"*3000000}]}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"TR-FINAL-ANSWER"}]}},
        {"type":"user","timestamp":"2026-12-14T00:02:00Z","message":{"content":"after tool result"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"AFTER-TR-OK"}]}}]
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
drain "$F" 1048576 12
r=$(python3 -I "$T/check.py" "$T/b" TOOLRES-BODY AFTER-TR-OK TR-FINAL-ANSWER)
[ "$(get "$r" has_TOOLRES_BODY)" = 0 ] && ok "oversize tool_result line: body not sent" || bad "tool_result body was sent"
[ "$(get "$r" has_TR_FINAL_ANSWER)" = 1 ] && ok "answer after the oversize tool_result line is not dropped" || bad "answer after the oversize line lost (carry)"
[ "$(get "$r" has_AFTER_TR_OK)" = 1 ] && ok "turn after the oversize tool_result delivered" || bad "turn after tool_result lost"

# 3c. a line over HARVEST_LINE_MAX is set aside and counted; the next turn still goes
F="$P/linemax.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"p3c"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"HUGE-LINE " + "y"*3000000}]}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"LM-FINAL-ANSWER"}]}},
        {"type":"user","timestamp":"2026-12-14T00:02:00Z","message":{"content":"after set-aside"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"AFTER-LM-OK"}]}}]
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
HARVEST_LINE_MAX=2000000 drain "$F" 1048576 12
r=$(python3 -I "$T/check.py" "$T/b" AFTER-LM-OK LM-FINAL-ANSWER)
[ "$(get "$r" has_LM_FINAL_ANSWER)" = 1 ] && ok "answer after the set-aside line is not dropped" || bad "answer after the set-aside line lost (carry)"
[ "$(get "$r" has_AFTER_LM_OK)" = 1 ] && ok "line over LINE_MAX: next turn delivered" || bad "next turn lost after set-aside"
[ "$(cat "$ST"/dlq/*.n 2>/dev/null | awk '{s+=$1} END{print s+0}')" -ge 1 ] && ok "line over LINE_MAX counted in the dead-letter count" || bad "set-aside line not counted"

# 4. bad JSON lines: set aside, counted, and the good turns around them still go
F="$P/bad-lines.jsonl"; reset
python3 -I - "$F" <<'PY'
import json, sys
g = lambda i: [{"type":"user","timestamp":"2026-12-14T00:00:0%dZ" % i,"message":{"content":"good %d" % i}},
               {"type":"assistant","message":{"content":[{"type":"text","text":"GOOD-ANSWER-%d" % i}]}}]
out = []
for i in range(3):
    out += [json.dumps(r) for r in g(i)]
    out.append('{"type":"user","message":{"content":"truncated ' if i < 2 else "not json at all")
open(sys.argv[1], "w").write("\n".join(out) + "\n")
PY
drain "$F" 16777216 3
r=$(python3 -I "$T/check.py" "$T/b" GOOD-ANSWER-0 GOOD-ANSWER-1 GOOD-ANSWER-2)
[ "$(get "$r" has_GOOD_ANSWER_0)$(get "$r" has_GOOD_ANSWER_1)$(get "$r" has_GOOD_ANSWER_2)" = 111 ] && ok "3 good turns delivered past 3 bad lines" || bad "bad lines stalled the chunk: $r"
dl=$(cat "$ST"/dlq/bad-lines.jsonl*.n 2>/dev/null || echo 0)
[ "$dl" = 3 ] && ok "dead-letter count is 3" || bad "dlq count $dl, want 3"
[ "$(wc -l < "$ST"/dlq/bad-lines.jsonl*.dlq)" = 3 ] && ok "dead-letter file holds the 3 lines" || bad "dlq file wrong"
[ "$(stat -c %a "$ST/dlq" | tail -c 4)" = 700 ] && ok "dead-letter dir is mode 700" || bad "dlq dir mode $(stat -c %a "$ST/dlq")"
# the state dir and what is in it are closed to other users, also a dir an older run left open
chmod 755 "$ST"; run "$F" 16777216
[ "$(stat -c %a "$ST" | tail -c 4)" = 700 ] && ok "a state dir left open is closed again" || bad "state dir mode $(stat -c %a "$ST")"
[ -z "$(find "$ST" -type f -perm /077)" ] && ok "no state file is open to others" || bad "state files open to others"
s=$(bash "$HERE/harvest.sh" --stats)
grep -q '^harvest_dlq_lines 4$' <<<"$s" && grep -q '^harvest_truncated_turns 0$' <<<"$s" && ok "--stats reports dlq_lines 4 (3 bad lines + 1 set-aside oversize line from test 3c), truncated_turns 0" || bad "stats: $s"
grep -q '^harvest_stalled_files 0$' <<<"$s" && ok "--stats stalled_files 0" || bad "stats stalled: $s"
# 5. --stats needs no token and counts a transcript that was never harvested (no false completeness)
P5="$T/p5"; mkdir -p "$P5/q"; F="$P5/q/never-seen.jsonl"; rm -rf "${ST:?}"/*; reset   # stats counts every transcript under its projects dir: this test gets its own
python3 -I - "$F" <<'PY'
import json, sys
rows = [{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"p5"}},
        {"type":"assistant","message":{"content":[{"type":"text","text":"A5"}]}}]
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
s=$(env -u PLASMA_MEMORY_TOKEN HARVEST_PROJECTS="$P5" bash "$HERE/harvest.sh" --stats)
u=$(awk '$1=="harvest_unread_bytes"{print $2}' <<<"$s")
[ -n "$u" ] && [ "$u" -gt 0 ] && ok "--stats prints with no token; a never-harvested file shows $u unread bytes" || bad "stats without token/never-seen: $s"
grep -q '^harvest_stalled_files [1-9]' <<<"$s" && ok "never-harvested file counted as stalled" || bad "never-seen not stalled: $s"
drain "$F" 16777216 2
s=$(HARVEST_PROJECTS="$P5" bash "$HERE/harvest.sh" --stats)
grep -q '^harvest_unread_bytes 0$' <<<"$s" && ok "after harvest: unread_bytes 0" || bad "unread after harvest: $s"

# 7. explicit runs fail loudly: no token anywhere = exit 3 with a named error; the hook path stays quiet exit 0
mkdir -p "$T/h7/.claude"; F7="$P/loud.jsonl"; reset
printf '{"type":"user","timestamp":"2026-12-14T00:00:00Z","message":{"content":"LOUD-P"}}\n' > "$F7"
out=$(env -u PLASMA_MEMORY_TOKEN HOME="$T/h7" bash "$HERE/harvest.sh" --all 2>&1); rc=$?
[ "$rc" = 3 ] && grep -q "harvest: no token" <<<"$out" && ok "--all without a token: exit 3 and a named error" || bad "--all without a token: rc=$rc out=$out"
env -u PLASMA_MEMORY_TOKEN HOME="$T/h7" bash "$HERE/harvest.sh" <<<'{}' ; [ "$?" = 0 ] && ok "hook path without a token: quiet exit 0" || bad "hook path without a token did not exit 0"
# the token file is read like the hook does (trailing newline stripped), and the stub sees the Bearer value
printf 'filetok\n' > "$T/h7/.claude/plasma-memory-token"
mkdir -p "$T/h7/.claude/projects/q" "$T/bin7"; cp "$F7" "$T/h7/.claude/projects/q/loud.jsonl"
printf '#!/bin/sh\ncat >/dev/null\nfor a in "$@"; do case "$a" in @/*) cat "${a#@}";; *) printf "%%s\\n" "$a";; esac; done > "%s/auth7"\necho "episode stored — scope=test"\n' "$T" > "$T/bin7/curl"; chmod +x "$T/bin7/curl"
PATH="$T/bin7:$PATH" env -u PLASMA_MEMORY_TOKEN HOME="$T/h7" bash "$HERE/harvest.sh" --all >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && grep -q "Bearer filetok" "$T/auth7" 2>/dev/null && ok "--all with only a token file: the stub saw the file token as the Bearer value" || bad "token file not used as Bearer (rc=$rc)"
# a refused send is named, with the HTTP code, and the offset stays
mkdir -p "$T/h8/.claude/projects/q"; cp "$F7" "$T/h8/.claude/projects/q/loud.jsonl"
mkdir -p "$T/bin8"; printf '#!/bin/sh\ncat >/dev/null\nprintf "denied\\n401"\n' > "$T/bin8/curl"; chmod +x "$T/bin8/curl"
out=$(PATH="$T/bin8:$PATH" HOME="$T/h8" bash "$HERE/harvest.sh" --all 2>&1)
grep -q "send failed: http=401" <<<"$out" && ok "a refused send is named with its HTTP code" || bad "refused send not named: $out"
grep -q "failed=1" <<<"$out" && ok "a refused send is counted in the --all failed= count" || bad "refused send not counted: $out"

# 10. backfill.sh drains a pre-seeded unread transcript to unread_bytes=0 (the --all path, not the hook path)
mkdir -p "$T/h10/.claude/projects/-pod-proj"; F10="$T/h10/.claude/projects/-pod-proj/seed.jsonl"
python3 -I - "$F10" <<'PY'
import json, sys
rows = []
for i in range(40):
    rows.append({"type":"user","timestamp":"2026-12-14T00:%02d:00Z" % i,"message":{"content":"seed prompt %d" % i}})
    rows.append({"type":"assistant","message":{"content":[{"type":"text","text":"seed answer %d " % i + "z"*2000}]}})
open(sys.argv[1], "w").write("\n".join(json.dumps(r) for r in rows) + "\n")
PY
reset
out=$(HOME="$T/h10" HARVEST_MAX_BYTES=16384 bash "$HERE/backfill.sh" 2>&1); rc=$?
[ "$rc" = 0 ] && grep -q "harvest_unread_bytes 0" <<<"$out" && ok "backfill drains a seeded transcript to unread_bytes=0" || bad "backfill did not drain: rc=$rc $(tail -n4 <<<"$out")"
[ "$(cat "$T"/b/*.json 2>/dev/null | grep -o 'seed prompt [0-9]*' | sort -u | wc -l | tr -d ' ')" = 40 ] && ok "all 40 seeded turns reached the store" || bad "seeded turns missing from the store"
# --archive keeps the token file of the real HOME (backfill switches HOME for its own state)
printf 'archtok\n' > "$T/h10/.claude/plasma-memory-token"; mkdir -p "$T/arch/pp"; cp "$F7" "$T/arch/pp/a.jsonl"
PATH="$T/bin7:$PATH" env -u PLASMA_MEMORY_TOKEN HOME="$T/h10" bash "$HERE/backfill.sh" --archive "$T/arch" >/dev/null 2>&1; rc=$?
[ "$rc" = 0 ] && grep -q "Bearer archtok" "$T/auth7" && ok "backfill --archive still finds the token file" || bad "--archive lost the token file (rc=$rc)"

# 11. What a harvester can lose. Each case has its own home.
cat > "$T/bin/curl" <<'C'
#!/bin/sh
n=$(ls "$HARVEST_TEST_BODIES" | wc -l)
if [ -n "${CURL_MAX:-}" ] && [ "$n" -ge "$CURL_MAX" ]; then cat >/dev/null; printf 'down\n503'; exit 0; fi
cat > "$HARVEST_TEST_BODIES/$(printf %06d "$n").json"
echo "episode stored — scope=test"
C
home() { export HOME="$T/$1"; P="$HOME/.claude/projects/p"; ST="$HOME/.claude/plasma-memory-state"; mkdir -p "$P"; reset; }
line() { # u|a|e|q|qb|sum TEXT : prompt, assistant text (mid-turn), final assistant text, added text (string, blocks), compaction summary
  jq -nc --arg k "$1" --arg t "$2" '
    if $k=="u" then {type:"user",timestamp:"2026-12-14T00:00:00Z",message:{content:$t}}
    elif $k=="a" then {type:"assistant",message:{stop_reason:"tool_use",content:[{type:"text",text:$t},{type:"tool_use",name:"Read",input:{}}]}}
    elif $k=="e" then {type:"assistant",message:{stop_reason:"end_turn",content:[{type:"text",text:$t}]}}
    elif $k=="q" then {type:"attachment",attachment:{type:"queued_command",commandMode:"prompt",prompt:$t}}
    elif $k=="qb" then {type:"attachment",attachment:{type:"queued_command",commandMode:"prompt",prompt:[{type:"text",text:$t}]}}
    elif $k=="fork" then {type:"user",timestamp:"2026-12-14T00:00:00Z",message:{content:[{type:"tool_result",tool_use_id:"x",content:"TOOL-BODY"},{type:"text",text:$t}]}}
    else {type:"user",isCompactSummary:true,timestamp:"2026-12-14T00:00:00Z",message:{content:$t}} end'
}
seen() { cat "$T"/b/*.json 2>/dev/null | jq -r '.params.arguments.text' | grep -c -- "$1"; }   # stored lines that hold the text
count() { ls "$T/b" | wc -l | tr -d ' '; }

home a1; F="$P/s.jsonl"; { line u A1-PROMPT; line a A1-HALF; } > "$F"; run "$F" 16777216
line e A1-END >> "$F"; run "$F" 16777216
[ "$(seen A1-HALF)$(seen A1-END)" = 11 ] && ok "A1: the end of a turn that was open at the first run is stored" || bad "A1: half=$(seen A1-HALF) end=$(seen A1-END)"
[ "$(seen '^CONTINUATION of a turn')" = 1 ] && ok "A1: it is marked as the rest of that turn" || bad "A1: no continuation mark"
{ line u A1-NEXT; line e A1-NEXT-END; } >> "$F"; run "$F" 16777216; run "$F" 16777216
[ "$(count)" = 3 ] && ok "A1: the next turn is one episode, and a run with nothing new sends nothing" || bad "A1: $(count) episodes, want 3"

home a2; F="$P/s.jsonl"; { line u A2-PROMPT; line a A2-BEFORE; line sum A2-SUMMARY; line e A2-AFTER; } > "$F"; run "$F" 16777216
[ "$(seen A2-SUMMARY)" = 0 ] && ok "A2: a compaction summary is not stored" || bad "A2: the summary was stored"
[ "$(count)$(seen A2-BEFORE)$(seen A2-AFTER)" = 111 ] && ok "A2: the turn goes on across the compaction" || bad "A2: n=$(count) before=$(seen A2-BEFORE) after=$(seen A2-AFTER)"

home a3; F="$P/s.jsonl"; { line u A3-PROMPT; line a A3-MID; line q A3-MAIL; line qb A3-TYPED; line e A3-END; } > "$F"; run "$F" 16777216
[ "$(seen A3-MAIL)$(seen A3-TYPED)" = 11 ] && ok "A3: mail and text that arrive during a turn are stored" || bad "A3: mail=$(seen A3-MAIL) typed=$(seen A3-TYPED)"
[ "$(count)" = 1 ] && ok "A3: they stay with the turn they arrived in" || bad "A3: $(count) episodes, want 1"
line q A3-LATE >> "$F"; run "$F" 16777216
[ "$(seen A3-LATE)" = 1 ] && ok "A3: one that arrives after a run is stored too" || bad "A3: the late one is lost"
[ "$(seen A3-MID)" = 1 ] && ok "text written in the middle of a turn is stored, not only the last" || bad "mid-turn text lost"

home a4; F="$P/s.jsonl"; D="$P/s/subagents"; mkdir -p "$D/deeper"; { line u A4-MAIN; line e A4-MAIN-END; } > "$F"
{ line u A4-TASK; line a A4-WORKING; line e A4-ANSWER; } > "$D/agent-1.jsonl"; echo '{"agentType":"Explore","description":"A4-ABOUT"}' > "$D/agent-1.meta.json"
{ line a A4-PARENT; line fork A4-FORK-TASK; line e A4-FORK-ANSWER; } > "$D/deeper/agent-2.jsonl"
{ line u A4-OPEN-TASK; line a A4-OPEN-MID; } > "$D/agent-3.jsonl"
run "$F" 16777216
[ "$(seen A4-TASK)$(seen A4-ANSWER)" = 11 ] && ok "A4: a helper's prompt and final answer are stored" || bad "A4: task=$(seen A4-TASK) answer=$(seen A4-ANSWER)"
[ "$(seen A4-FORK-TASK)$(seen A4-FORK-ANSWER)" = 11 ] && ok "A4: a forked helper's too, one folder deeper" || bad "A4: fork task=$(seen A4-FORK-TASK) answer=$(seen A4-FORK-ANSWER)"
[ "$(seen A4-WORKING)$(seen A4-PARENT)$(seen TOOL-BODY)" = 000 ] && ok "A4: not its steps, its parent's text or a tool result" || bad "A4: helper steps were stored"
[ "$(seen '^HELPER AGENT (Explore): A4-ABOUT')" = 1 ] && ok "A4: the episode says it is a helper's" || bad "A4: no helper mark"
[ "$(cat "$T"/b/*.json | jq -r '.params.arguments.session_id' | sort -u)" = s ] && ok "A4: under the session that started it" || bad "A4: wrong session id"
[ "$(seen A4-OPEN)" = 0 ] && ok "A4: a helper still at work is left for later" || bad "A4: an open helper was sent"
line e A4-OPEN-ANSWER >> "$D/agent-3.jsonl"; bash "$HERE/harvest.sh" --all >/dev/null 2>&1
[ "$(seen A4-OPEN-TASK)$(seen A4-OPEN-ANSWER)" = 11 ] && ok "A4: and sent by --all when it has finished" || bad "A4: finished helper not sent by --all"
n=$(count); bash "$HERE/harvest.sh" --all >/dev/null 2>&1; [ "$(count)" = "$n" ] && ok "A4: a second --all sends nothing" || bad "A4: helpers sent again"
grep -q '^harvest_unread_bytes 0$' <<<"$(bash "$HERE/harvest.sh" --stats)" && ok "A4: --stats counts helper transcripts as read" || bad "A4: stats: $(bash "$HERE/harvest.sh" --stats)"
home a6; F="$P/s.jsonl"; { line u A6-PROMPT; line e A6-END; } > "$F"; J=$(command -v jq); mkdir -p "$T/bin6"
printf '#!/bin/sh\ncase "$*" in *"def parts("*) exit 5;; esac\nexec "%s" "$@"\n' "$J" > "$T/bin6/jq"; chmod +x "$T/bin6/jq"
out=$(PATH="$T/bin6:$PATH" bash "$HERE/harvest.sh" --all 2>&1)
[ "$(cat "$ST"/s.jsonl_.off 2>/dev/null || echo 0)" = 0 ] && ok "A6: a failed step leaves the offset where it was" || bad "A6: the offset moved to $(cat "$ST"/s.jsonl_.off)"
grep -q "failed=1" <<<"$out" && ok "A6: it is counted as failed" || bad "A6: not counted: $out"
grep -q '^harvest_failed_files 1$' <<<"$(bash "$HERE/harvest.sh" --stats)" && ok "A6: --stats shows the file" || bad "A6: --stats is silent"
[ ! -e "$ST/s.jsonl_.lock" ] && ok "A6: the lock is given back" || bad "A6: lock left behind"
run "$F" 16777216; [ "$(seen A6-END)" = 1 ] && grep -q '^harvest_failed_files 0$' <<<"$(bash "$HERE/harvest.sh" --stats)" && ok "A6: the next good run stores the turn and clears the count" || bad "A6: turn lost after a failed step"

# a turn that grows after a half-finished send: its parts are numbered again, none may be left out
home grow; F="$P/s.jsonl"; w() { seq -f "$1%05g" 1 "$2" | tr '\n' ' '; }
{ line u GROW; line a "$(w M 60)"; line a "$(w N 60)"; } > "$F"
CURL_MAX=2 HARVEST_PART_CHARS=200 run "$F" 16777216
line q "$(w Q 60)" >> "$F"; for _ in 1 2 3; do HARVEST_PART_CHARS=200 run "$F" 16777216; done
miss=$(cat "$T"/b/*.json | python3 -I -c '
import json, re, sys
d, s, out = json.JSONDecoder(), sys.stdin.read(), ""
while s.strip():
    o, n = d.raw_decode(s.lstrip()); s = s.lstrip()[n:]
    out += re.sub(r"^\[PART \d+/\d+\]\n", "", o["params"]["arguments"]["text"])
print(sum("%s%05d" % (k, i) not in out for k in "MNQ" for i in range(1, 61)))')
[ "$miss" = 0 ] && ok "a turn that grows after a half-finished send loses no part" || bad "grown turn: $miss of 180 marks missing"

# 12. stored turns against the transcript itself, by a reader that shares no code with harvest.sh
home cov; SRC="$T/cov/src"; mkdir -p "$SRC/s1/subagents"
python3 -I - "$SRC" <<'PY'
import json, random, sys
r = random.Random(7); n = 0
def t(k):
    global n; n += 1
    return "%s-%05d " % (k, n) + " ".join(r.choice(["alpha", "beta", "token: x9", 'DB_PASSWORD="x 9"', '{"token": "x9"}', "ünï", "gamma"]) for _ in range(r.randrange(1, 40)))
def u(s, **k): return dict({"type":"user","timestamp":"2026-12-14T00:00:00.000Z","message":{"content":s}}, **k)
def a(stop, *b): return {"type":"assistant","message":{"stop_reason":stop,"content":list(b)}}
def x(s): return {"type":"text","text":s}
rows = []
for i in range(60):
    rows.append(u(t("P")) if i % 3 else u([x(t("P")), x(t("P2"))]))
    for _ in range(r.randrange(0, 6)):
        rows.append(a("tool_use", x(t("MID")), {"type":"tool_use","name":"Bash","input":{"command":t("CMD") + "\nsecond line"}}))
        rows.append(u([{"type":"tool_result","tool_use_id":"i","content":t("RESULT")}]))
        if r.random() < .3: rows.append({"type":"attachment","attachment":{"type":"queued_command","prompt":t("MAIL")}})
        if r.random() < .15: rows.append(u(t("SUMMARY"), isCompactSummary=True))
    if r.random() < .9: rows.append(a("end_turn", x(t("END"))))
w = lambda f, q: open(f, "w").write("".join(json.dumps(e) + "\n" for e in q))
w(sys.argv[1] + "/s1.jsonl", rows)
for h in range(4):
    w(sys.argv[1] + "/s1/subagents/agent-%d.jsonl" % h, [u(t("TASK")), a("tool_use", x(t("STEP"))), a("end_turn", x(t("ANSWER")))])
PY
out=$(python3 -I "$HERE/harvest_coverage.py" replay "$SRC" s1 --cuts 40); rc=$?; echo "$out"
[ "$rc" = 0 ] && grep -q '^turns=6[01] missing=0 cut=0 helpers=4 helper_turns_missing=0 ' <<<"$out" && ok "every turn and helper of the transcript is stored, whole" || bad "coverage: rc=$rc $out"
out=$(python3 -I "$HERE/harvest_coverage.py" replay "$SRC" s1 --cuts 40 --drop 9); [ "$?" = 1 ] && ok "control: with every ninth stored body left out the comparison fails" || bad "control passed: $out"

# 13. redaction of name=value secrets: a prefix on the name, a quoted value, JSON, a longer name. Every value here is made up.
home red; F="$P/s.jsonl"
{ line u 'APP_TOKEN=MADEUP-a1 DB_PASSWORD=MADEUP-a2 SOME_API_KEY=MADEUP-a3 KEPT-a'
  line a "password=\"MADEUP-b1 MADEUP-b2\" token='MADEUP-b3 MADEUP-b4' KEPT-b"
  line q '{"password": "MADEUP-c1", "accessToken":"MADEUP-c2", "user": "KEPT-c"}'
  line a 'AWS_SECRET_ACCESS_KEY=MADEUP-d1 client_secret_key: MADEUP-d2 KEPT-d'
  jq -nc --arg c "curl -d \"{\\\"password\\\": \\\"MADEUP-e1 MADEUP-e2\\\"}\" -H KEPT-e; X_TOKEN=\"MADEUP-e3 \\\" MADEUP-e4\" run" \
    '{type:"assistant",message:{stop_reason:"tool_use",content:[{type:"tool_use",name:"Bash",input:{command:$c}}]}}'
  line e 'the word "token:" in the file, and max tokens: 4096, stay as they are KEPT-f'; } > "$F"
run "$F" 16777216
red() { [ "$(seen "MADEUP-$1")$(seen "KEPT-$1")" = 01 ] && ok "redacted: $2" || bad "not redacted, or text lost: $2 (lines with a value: $(seen "MADEUP-$1"), with the text beside it: $(seen "KEPT-$1"))"; }
red a "NAME_TOKEN=, DB_PASSWORD=, SOME_API_KEY="
red b "a value in double or single quotes, to its closing quote"
red c "JSON, the name in quotes"
red d "a name that goes on after the word (AWS_SECRET_ACCESS_KEY=)"
red e "a tool call's command line, with escaped quotes"
[ "$(seen 'the word "token:" in the file, and max tokens: 4096, stay as they are KEPT-f')" = 1 ] && ok "redaction leaves text that holds no value alone" || bad "redaction took plain text"

# 14. a part the store refuses as a secret is counted and passed; a deleted one counts as stored
cat > "$T/bin/curl" <<'C'
#!/bin/sh
body=$(cat)
case "$body" in
  *REFUSE-ME*) printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32603,"message":"refused","data":{"code":"looks_secret"}}}\n200'; exit 0;;
  *DELETED-ONE*) echo "episode passed over, it was deleted — scope=test"; exit 0;;
esac
printf '%s' "$body" > "$HARVEST_TEST_BODIES/$(printf %06d "$(ls "$HARVEST_TEST_BODIES" | wc -l)").json"
echo "episode stored — scope=test"
C
home ref; F="$P/s.jsonl"; { line u REFUSE-ME; line e R1-END; line u DELETED-ONE; line e R2-END; line u R3-PROMPT; line e R3-END; } > "$F"
run "$F" 16777216
[ "$(seen R3-END)$(seen R1-END)" = 10 ] && ok "a refused part and a deleted one do not hold back the turns after them" || bad "a refused part or a deleted one stalled the turns after it: r3=$(seen R3-END)"
[ "$(cat "$ST"/s.jsonl_.off)" -eq "$(wc -c < "$F")" ] && ok "the offset reached the end of the file" || bad "offset short"
grep -q '^harvest_refused_parts 1$' <<<"$(bash "$HERE/harvest.sh" --stats)" && ok "--stats counts the refused part" || bad "stats: $(bash "$HERE/harvest.sh" --stats)"

# 15. the scopes file: with none nothing is sent, and a "-" line keeps a folder out
unset PLASMA_MEMORY_SCOPE
home sc; F="$P/s.jsonl"; { line u S1-PROMPT; line e S1-END; } > "$F"; run "$F" 16777216
[ "$(count)" = 0 ] && ok "no scopes file: nothing is sent" || bad "sent without a scopes file"
out=$(bash "$HERE/harvest.sh" --all 2>&1); rc=$?
[ "$rc" = 3 ] && grep -q "no scopes file" <<<"$out" && ok "no scopes file: --all says so and exits 3" || bad "--all without scopes: rc=$rc $out"
printf '* notes\nwork/kept-out -\n' > "$HOME/.claude/plasma-memory-scopes"; run "$F" 16777216 /srv/u/Work/Kept.Out
[ "$(count)" = 0 ] && ok "a never-stored line wins over a line before it" || bad "a kept-out folder was sent"
# --all knows a folder only by the name Claude Code gave it
mkdir -p "$HOME/.claude/projects/-srv-u-work-kept-out"; cp "$F" "$HOME/.claude/projects/-srv-u-work-kept-out/k.jsonl"; rm "$F"
bash "$HERE/harvest.sh" --all >/dev/null 2>&1
[ "$(count)" = 0 ] && ok "a never-stored line with a '/' holds under --all too" || bad "--all sent a kept-out folder"
grep -q '^harvest_unread_bytes 0$' <<<"$(bash "$HERE/harvest.sh" --stats)" && ok "--stats does not count a kept-out folder" || bad "kept-out folder counted as unread"
{ line u S1-PROMPT; line e S1-END; } > "$F"
printf 'work/garden garden\n' > "$HOME/.claude/plasma-memory-scopes"; run "$F" 16777216 /srv/u/elsewhere
[ "$(count)" = 0 ] && ok "a folder that no line matches is not stored" || bad "sent an unmatched folder"
printf '* notes\n' > "$HOME/.claude/plasma-memory-scopes"; run "$F" 16777216
[ "$(cat "$T"/b/*.json | jq -r '.params.arguments.scope' | sort -u)" = notes ] && ok "the folder's scope comes from the file" || bad "wrong scope"

exit $fail
