#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Keeps the history of your Claude Code sessions in Plasma Memory, one EPISODE a turn.
# Needs bash 3.2 or newer, jq and curl. Sending the same turn twice stores it once, and each
# run goes on from where the last one stopped.
#
#   Stop and SessionEnd hook:  hook JSON on stdin ({transcript_path, session_id, cwd})
#   all sessions:              harvest.sh --all            (~/.claude/projects and helper agents)
#   the same, detached:        harvest.sh --all --background   (for SessionStart, so that a
#                              session that was killed is picked up at the next start)
#   what is still unread:      harvest.sh --stats
#
# An episode holds the PROMPT, the OUTCOME (every text the assistant wrote in the turn, in
# order) and the ACTIONS (tool names, file paths and the first line of each command). Tool
# results are never sent. What looks like a secret is replaced by [REDACTED] before anything
# leaves the machine; that is a net, not a proof.
#
# A turn stays open until the next prompt, so text written after a run is stored as its
# CONTINUATION. Text that arrives during a turn is kept with it (ADDED DURING THE TURN). A
# compaction summary is not a prompt and is not stored. A helper agent's own transcript
# (<session>/subagents/) gives its prompt and its final answer, once the helper has finished.
#
# Which folders are stored, and in which scope, is your own file (see scope-map.sh). With no
# such file nothing is sent.
#
# Settings: PLASMA_MEMORY_URL (default http://127.0.0.1:3000/mcp), PLASMA_MEMORY_TOKEN or
#   PLASMA_MEMORY_TOKEN_FILE (default ~/.claude/plasma-memory-token), PLASMA_MEMORY_SCOPE and
#   PLASMA_MEMORY_SCOPES (see scope-map.sh), HARVEST_MAX_BYTES (read per run, 16 MiB),
#   HARVEST_PART_CHARS (longest part of one episode, 100000), HARVEST_LINE_MAX (a longer line
#   is set aside and counted, 64 MiB), HARVEST_HELPER_IDLE_MIN (a helper with no final answer
#   is sent after this idle time, 60), HARVEST_PROJECTS (~/.claude/projects), HARVEST_DEBUG=1.
set -uo pipefail
# The chunks and the dead-letter lines hold transcript text that is not yet redacted: nothing
# written here is open to other users of the machine.
umask 077
MEMORY_URL="${PLASMA_MEMORY_URL:-http://127.0.0.1:3000/mcp}"
TOKEN="${PLASMA_MEMORY_TOKEN:-}"
TOKEN_FILE="${PLASMA_MEMORY_TOKEN_FILE:-$HOME/.claude/plasma-memory-token}"
if [ -z "$TOKEN" ] && [ -r "$TOKEN_FILE" ]; then TOKEN=$(tr -d '\r\n' < "$TOKEN_FILE"); fi
# LOUD: an explicit run (--all, backfill) names every reason it did not send. The Stop-hook path stays
# quiet and exits 0, so a missing token or a down store can never block a session.
LOUD=""; [ "${1:-}" = "--all" ] && LOUD=1
warn() { [ -n "$LOUD" ] && printf 'harvest: %s\n' "$*" >&2; return 0; }
STATE_DIR="${HOME}/.claude/plasma-memory-state"
PROJECTS="${HARVEST_PROJECTS:-$HOME/.claude/projects}"
mkdir -p "$STATE_DIR"; chmod 700 "$STATE_DIR" 2>/dev/null   # also one an older run left open
SENDFAIL_F="$STATE_DIR/.sendfail.$$"   # one line per refused send in this run (post_stdin runs in a subshell)
# Input cap per run (bytes of whole lines read from the saved offset).
MAX_BYTES="${HARVEST_MAX_BYTES:-16777216}"
PART_CHARS="${HARVEST_PART_CHARS:-100000}"
LINE_MAX="${HARVEST_LINE_MAX:-67108864}"   # a single line above this is set aside, never read whole
DLQ_DIR="$STATE_DIR/dlq"; mkdir -p "$DLQ_DIR"; chmod 700 "$DLQ_DIR" 2>/dev/null

# The scope map is shared with the session brief. Without it nothing is sent: a session filed
# in the wrong scope is worse than one that is not stored.
SELF="${BASH_SOURCE[0]}"
SELF_DIR="$(cd "$(dirname "$SELF")" && pwd)"
# shellcheck source=scope-map.sh
[ -f "$SELF_DIR/scope-map.sh" ] && . "$SELF_DIR/scope-map.sh"
declare -F scope_for >/dev/null || { echo "harvest: scope-map.sh is not beside this script; nothing sent" >&2; [ -n "$LOUD" ] && exit 3; exit 0; }
command -v jq >/dev/null 2>&1 || { [ -n "$LOUD" ] && echo "harvest: jq not found on PATH" >&2 && exit 3; exit 0; }
if [ "${1:-}" = "--all" ] && [ -z "${PLASMA_MEMORY_SCOPE:-}" ] && ! scopes_readable; then
  echo "harvest: no scopes file at $(scopes_file): nothing is sent" >&2
  exit 3
fi
if [ -z "$TOKEN" ] && [ "${1:-}" != "--stats" ]; then   # --stats only reads local state: no token needed
  [ -n "$LOUD" ] && echo "harvest: no token: PLASMA_MEMORY_TOKEN is empty and $TOKEN_FILE is missing or unreadable" >&2 && exit 3
  exit 0
fi

# Turn segmentation + OUTCOME + redaction, all in one jq pass. Redaction runs
# on every field that is sent. Patterns: bearer/basic auth headers, common
# provider token shapes, AWS key ids, PEM blocks, and name=value secrets: also with something in
# front of the name (DB_PASSWORD), a longer name (SECRET_ACCESS_KEY), JSON, and a quoted value, which
# goes up to its closing quote. harvest_coverage.py holds the same rules; change both.
# One definition of "this line starts a turn", shared by the episode program and the
# chunk-end trim. A line that holds a tool result AND text starts one too: that is how a
# forked helper gets its task.
read -r -d '' PDEF <<'JQ' || true
def is_prompt: .type=="user" and .isCompactSummary != true and (.message.content | if type=="string" then (length>0) elif type=="array" then any(.[]; .type=="text" and ((.text//"")|length>0)) else false end);
JQ
read -r -d '' RDEF <<'JQ' || true
def redact:
  gsub("(?i)(?<h>authorization:\\s*)(bearer|basic)\\s+[A-Za-z0-9._~+/=-]+"; "\(.h)[REDACTED]")
  | gsub("(?i)\\bbearer\\s+[A-Za-z0-9._~+/=-]{16,}"; "Bearer [REDACTED]")
  | gsub("\\b(sk-[A-Za-z0-9_-]{16,}|sk-ant-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}|glpat-[A-Za-z0-9_-]{16,})"; "[REDACTED]")
  | gsub("\\bAKIA[0-9A-Z]{16}\\b"; "[REDACTED]")
  | gsub("-----BEGIN [A-Z ]*PRIVATE KEY-----[\\s\\S]*?-----END [A-Z ]*PRIVATE KEY-----"; "[REDACTED PRIVATE KEY]")
  | gsub("(?i)(?<h>(?:password|passwd|secret|token|api[_-]?key)(?:[_-]?(?:access|key|value|base))*\\\\*[\"']?\\s*[=:]+>?\\s*)(?:\\\\+\"(?!\\s)[^\"\\n]*\"|\\\\+'(?!\\s)[^'\\n]*'|\"(?!\\s)[^\"\\\\\\n]*(?:\\\\.[^\"\\\\\\n]*)*\"|'(?!\\s)[^'\\\\\\n]*(?:\\\\.[^'\\\\\\n]*)*'|\\\\*[\"']?[^\\s\"',;]+)"; "\(.h)[REDACTED]");
JQ
read -r -d '' JQ_PROG <<'JQ' || true
def txt($c): $c | if type=="string" then . else ([.[]?|select(.type=="text")|.text]|join("\n")) end;
# The list starts with a "lead" entry: what comes before this chunk's first prompt. After offset 0 it is the
# rest of an earlier turn (cont); at offset 0 it is text with no prompt in this file (a forked helper).
def lead: {ts:(if $lead.ts != "" then $lead.ts else (first(.[]|.timestamp//empty)//"") end), cont:$lead.cont, lead:true, prompt:"", notes:[], cmds:[], outs:[]};
[ reduce .[] as $e ([lead];
   if ($e|is_prompt) then . + [{ts:($e.timestamp//""), prompt:(txt($e.message.content)), notes:[], cmds:[], outs:[]}]
   elif ($e.type=="attachment" and $e.attachment.type=="queued_command") then .[-1].notes += [txt($e.attachment.prompt)|select(length>0)]
   elif ($e.type=="assistant") then
     (.[-1].cmds += [ $e.message.content[]? | select(.type=="tool_use")
        | (if .name=="Bash" then ((.input.command//""|tostring)|split("\n")[0])
           elif (.name=="Edit" or .name=="Write") then (.name+" "+(.input.file_path//""))
           else .name end) ])
     | .[-1].outs += [txt($e.message.content)|select(length>0)]
   else . end)
| if $lead.helper and ($lead.cont|not) and length>1 then .[1:] else . end   # text before a helper's task is the parent's own
| .[] | {ts, cont:(.cont//false), lead:(.lead//false), prompt:(.prompt|redact), notes:(.notes|join("\n\n")|redact),
         out:((if $lead.helper then (.outs[-1]//"") else (.outs|join("\n\n")) end)|redact), cmds:(.cmds|map(redact))} ]
JQ
JQ_PROG="$PDEF"$'\n'"$RDEF"$'\n'"$JQ_PROG"
# One turn -> one or more episode units. Nothing is clipped: a turn longer than PART_CHARS
# is split into numbered parts, never cut. A continuation (a chunk that began mid-turn) is
# marked, and dropped only when it holds no text at all and no tool call. $helper is the first
# line of a helper agent's episode ("" for a session); a helper's tool calls are not listed.
read -r -d '' UNITS_PROG <<'JQ' || true
def parts($n): . as $t | (($t|length)/$n|ceil) as $k
  | if $k<=1 then [$t] else [range(0;$k) as $i | "[PART \($i+1)/\($k)]\n" + $t[$i*$n:($i+1)*$n]] end;
def body: $helper + (if .cont then "CONTINUATION of a turn begun in an earlier run\n" elif .lead then "PROMPT: (none in this record)" else "PROMPT: " + .prompt end)
  + (if (.notes|length)>0 then "\nADDED DURING THE TURN: " + .notes else "" end)
  + (if (.out|length)>0 then "\nOUTCOME: " + .out else "" end)
  + if $helper != "" then "" else "\nACTIONS: " + (.cmds|length|tostring) + " tool call(s)" + (if (.cmds|length)>0 then " — " + (.cmds|join(" ; ")) else "" end) end;
[ .[] | select((.lead|not) or (.out|length)>0 or (.notes|length)>0 or ($helper=="" and (.cmds|length)>0)) | {ts, text:(body|parts($n))} | . as $x | $x.text[] | {ts:$x.ts, text:.} ]
JQ

# Stream a transcript one line at a time (bounded memory) and print the 1-based
# line numbers of its prompts. A line that is not valid JSON counts as none.
prompt_lines() { jq -R -c "$PDEF"' try (fromjson | if type=="object" and is_prompt then 1 else 0 end) catch 0' "$1" 2>/dev/null | awk '$1==1{print NR}'; }

# POST one JSON-RPC body from stdin (never a command-line argument: a part can be hundreds of
# KB, past the per-argument limit). The token goes in through a file descriptor, so that it is
# in no process list. 0: the store has it (or it was deleted there and stays deleted).
# 2: refused for good, it looks like a secret. 1: not stored, try again later.
post_stdin() {
  local r code
  r=$(curl -s -m30 -w '\n%{http_code}' -X POST "$MEMORY_URL" -H @<(printf 'authorization: Bearer %s\n' "$TOKEN") -H "content-type: application/json" --data-binary @-)
  if grep -Fq -e "episode stored — scope=" -e "episode passed over, it was deleted — scope=" <<<"$r"; then return 0; fi
  if grep -Fq '"code":"looks_secret"' <<<"$r"; then return 2; fi
  code=$(tail -n1 <<<"$r"); case "$code" in [0-9][0-9][0-9]) ;; *) code=000;; esac
  [ -n "$LOUD" ] && echo x >> "$SENDFAIL_F"
  warn "send failed: http=$code url=$MEMORY_URL (the store did not say stored; the offset stays)"
  return 1
}

# ISO-8601 → epoch in jq (portable: no GNU `date -d`, which macOS lacks).
epoch_of() { jq -rn --arg t "$1" '$t | sub("\\.[0-9]+";"") | sub("Z$";"Z") | (try fromdateiso8601 catch (now|floor))'; }

# harvest_file FILE SCOPE_HINT SESSION [HELPER_LINE]: HELPER_LINE is set for a helper agent's transcript.
harvest_file() {
  local file="$1" hint="$2" sess="$3" helper="${4:-}"
  [ -f "$file" ] || { echo 0; return 0; }
  # A never-stored line wins, whether it matches the folder or the transcript's own path.
  local scope
  if never_stored "$hint" || never_stored "$file"; then echo 0; return 0; fi
  scope=$(scope_for "$hint") || { warn "no scope for $hint: not sent (add a line to $(scopes_file))"; echo 0; return 0; }
  local key lockd last eps total
  key=$(basename "$file" | tr -c 'a-zA-Z0-9._-' '_')
  lockd="$STATE_DIR/$key.lock"
  # Portable lock (mkdir is atomic; no flock on macOS). A Stop hook and the
  # backstop sweep must not double-send the same turns.
  if ! mkdir "$lockd" 2>/dev/null; then
    # Stale lock (>10 min) from a killed run: break it.
    if [ -n "$(find "$lockd" -maxdepth 0 -mmin +10 2>/dev/null)" ]; then rmdir "$lockd" 2>/dev/null; mkdir "$lockd" 2>/dev/null || { warn "$key: lock busy, skipped"; echo 0; return 0; }
    else warn "$key: lock busy (another run holds it), skipped"; echo 0; return 0; fi
  fi
  # Never slurp the whole transcript. State is a BYTE OFFSET
  # (statef.off) to the first unread line, plus how many episodes of the chunk
  # at that offset were already stored (.skip). Each run reads at most
  # HARVEST_MAX_BYTES of whole lines from the offset, so memory is bounded by
  # the cap, not by the transcript size.
  local offf="$STATE_DIR/$key.off" skipf="$STATE_DIR/$key.skip" failf="$STATE_DIR/$key.fail" off size chunk used skip pin lim
  size=$(wc -c < "$file" 2>/dev/null | tr -d ' '); size=${size:-0}
  if [ -f "$offf" ]; then off=$(cat "$offf" 2>/dev/null); else off=0; echo 0 > "$offf"; echo 0 > "$skipf"; fi
  case "$off" in ''|*[!0-9]*) off=0;; esac
  if [ "$off" -gt "$size" ]; then off=0; echo 0 > "$skipf"; fi   # transcript replaced/truncated: drop the stale skip too
  # .skip = "units stored" and the chunk length they were counted in. The next run reads that same
  # length again: a turn that grew meanwhile would number its units differently and lose some.
  skip=0; pin=0; [ -f "$skipf" ] && read -r skip pin < "$skipf"
  case "$skip" in ''|*[!0-9]*) skip=0;; esac
  case "$pin" in ''|*[!0-9]*) pin=0;; esac
  [ "$skip" -gt 0 ] && [ "$pin" -gt 0 ] || { skip=0; pin=0; }   # a count with no length: send the chunk again (keys are content-addressed)
  lim=$MAX_BYTES; [ "$pin" -gt 0 ] && lim=$pin
  chunk=$(mktemp "$STATE_DIR/chunk.XXXXXX") || { rmdir "$lockd"; echo 0; return 0; }
  echo "$file" > "$STATE_DIR/$key.path"
  # Release the lock if the shell is signalled mid-run.
  trap 'rm -f "$chunk" "$chunk".*; rmdir "$lockd" 2>/dev/null; exit 130' INT TERM
  # A step that fails leaves the offset where it was, is counted (--stats, --all) and returns 1.
  step_failed() {
    warn "$key: $1 failed ($(jq --version 2>&1 | head -n1)); offset unchanged"
    echo $(( $(cat "$failf" 2>/dev/null || echo 0) + 1 )) > "$failf"
    rm -f "$chunk" "$chunk".*; rmdir "$lockd"; trap - INT TERM; echo 0
  }
  local contf="$STATE_DIR/$key.cont" dlqf="$DLQ_DIR/$key.dlq" dlqn="$DLQ_DIR/$key.n"
  tail -c +$((off+1)) "$file" 2>/dev/null | head -c "$lim" > "$chunk"
  used=$(wc -c < "$chunk" | tr -d ' ')
  local capped=0; [ "$pin" = 0 ] && [ "$used" -ge "$MAX_BYTES" ] && capped=1
  if [ "$used" -gt 0 ] && [ "$(tail -c1 "$chunk" | od -An -tx1 | tr -d ' ')" != "0a" ]; then
    # Drop a trailing partial line (still being written, or cut by the cap).
    local part; part=$(tail -n1 "$chunk" | wc -c | tr -d ' ')
    if [ "$part" -ge "$used" ] && [ "$used" -ge "$lim" ]; then
      # ONE line longer than the cap. Raw bytes are never sent (they would carry
      # tool_result bodies and split secrets). The line is read whole, as one chunk, and goes
      # through the normal path: only prompt, assistant text and tool names are kept, the whole
      # decoded text is redacted, THEN split into parts. Waits until its newline exists. A line
      # over HARVEST_LINE_MAX is not read: a marker (offset, size) goes to the local dead-letter
      # file, is counted, and the offset moves past it; the bytes stay in the transcript.
      local ll; ll=$(tail -c +$((off+1)) "$file" | head -n1 | wc -c | tr -d ' ')
      if [ "$(tail -c +$((off+ll)) "$file" | head -c1 | od -An -tx1 | tr -d ' ')" != "0a" ]; then
        rm -f "$chunk"; rmdir "$lockd"; trap - INT TERM; echo 0; return 0
      fi
      if [ "$ll" -le "$LINE_MAX" ]; then
        { tail -c +$((off+1)) "$file" | head -n1; } > "$chunk" || true
        used=$ll; capped=0
      else
        ( umask 077; printf '{"oversize_line":{"offset":%s,"bytes":%s}}\n' "$off" "$ll" >> "$dlqf" )
        echo $(( $(cat "$dlqn" 2>/dev/null || echo 0) + 1 )) > "$dlqn"
        echo $((off+ll)) > "$offf"; echo 0 > "$skipf"
        rm -f "$chunk"; rmdir "$lockd"; trap - INT TERM; echo 0; return 0
      fi
    else
      head -c $((used-part)) "$chunk" > "$chunk.t" && mv "$chunk.t" "$chunk"
      used=$((used-part))
    fi
  fi
  if [ "$used" -le 0 ]; then rm -f "$chunk"; rmdir "$lockd"; trap - INT TERM; echo 0; return 0; fi
  if [ "$capped" = 1 ]; then
    # The cap cut the chunk: end it before its last prompt so the next chunk starts at a
    # prompt and no turn is split. A single turn longer than the cap is sent as it is; the
    # next chunk continues it (every byte of it is still sent).
    local lp; lp=$(prompt_lines "$chunk" | tail -n1)
    if [ -n "$lp" ] && [ "$lp" -gt 1 ]; then
      head -n $((lp-1)) "$chunk" > "$chunk.t" && mv "$chunk.t" "$chunk"
      used=$(wc -c < "$chunk" | tr -d ' ')
    fi
  fi
  # Line-by-line parse: a bad line goes to the dead-letter file (local, mode 600, never
  # sent) and is counted; it can no longer stall the whole chunk.
  jq -R -c '. as $l | try (fromjson | if type=="object" then {g:.} else {b:1,l:$l} end) catch {b:1,l:$l}' "$chunk" > "$chunk.p" 2>/dev/null \
    || { step_failed "line parse"; return 1; }
  jq -c 'select(.b) | .l' "$chunk.p" > "$chunk.bad" 2>/dev/null || { step_failed "bad-line split"; return 1; }
  jq -c 'select(.g) | .g' "$chunk.p" > "$chunk.g" 2>/dev/null || { step_failed "good-line split"; return 1; }
  # A helper is sent when its last message is a final answer, or when it has been idle for long.
  if [ -n "$helper" ] && [ "$capped" = 0 ] && [ "$pin" = 0 ] && [ -z "$(find "$file" -mmin +"${HARVEST_HELPER_IDLE_MIN:-60}" 2>/dev/null)" ]; then
    local done_; done_=$(jq -n 'reduce (inputs|select(.type=="user" or .type=="assistant")) as $e (null; $e)
      | (.type=="assistant" and (.message.stop_reason|. != null and . != "tool_use"))' "$chunk.g" 2>/dev/null) || { step_failed "helper check"; return 1; }
    if [ "$done_" != true ]; then rm -f "$chunk" "$chunk".*; rmdir "$lockd"; trap - INT TERM; echo 0; return 0; fi
  fi
  # A turn is open until the next prompt: whatever a later run finds before that prompt continues it.
  local lead; lead=$(jq -nc --arg ts "$(cat "$contf" 2>/dev/null)" --argjson off "$off" --arg h "$helper" '{ts:$ts,cont:($off>0),helper:($h!="")}')
  eps=$(jq -s --argjson lead "$lead" "$JQ_PROG" "$chunk.g" 2>/dev/null) || { step_failed "turn program"; return 1; }
  jq -c --argjson n "$PART_CHARS" --arg helper "$helper" "$UNITS_PROG" <<<"$eps" 2>/dev/null | jq -c '.[]' > "$chunk.u" 2>/dev/null || { step_failed "unit program"; return 1; }
  total=$(wc -l < "$chunk.u" | tr -d ' ')
  last=$skip
  # Move past this chunk: offset, start time of the open turn, dead-letter lines and counts. Offset LAST.
  finish_chunk() {
    local nb; nb=$(wc -l < "$chunk.bad" | tr -d ' ')
    if [ "${nb:-0}" -gt 0 ]; then
      ( umask 077; cat "$chunk.bad" >> "$dlqf" )
      echo $(( $(cat "$dlqn" 2>/dev/null || echo 0) + nb )) > "$dlqn"
    fi
    jq -r '.[-1].ts // ""' <<<"$eps" > "$contf"; rm -f "$failf"
    echo $((off+used)) > "$offf"; echo 0 > "$skipf"
  }
  if [ "$total" -le "$last" ]; then finish_chunk; rm -f "$chunk" "$chunk".*; rmdir "$lockd"; trap - INT TERM; echo 0; return 0; fi
  local n=0 sent_through=$last seg ts epoch
  while IFS= read -r seg; do
    ts=$(jq -r '.ts' <<<"$seg"); epoch=$(epoch_of "$ts")
    local prc=0
    jq -c --arg s "$scope" --arg sid "$sess" --argjson ca "$epoch" \
      '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"memory_ingest_episode",arguments:{scope:$s,session_id:$sid,created_at:$ca,text:.text}}}' <<<"$seg" | post_stdin || prc=$?
    case "$prc" in
      0) n=$((n+1)); sent_through=$((sent_through+1));;
      2) # Sending it again would be refused again: count it and go on. The text stays in the transcript.
         echo $(( $(cat "$STATE_DIR/$key.refused" 2>/dev/null || echo 0) + 1 )) > "$STATE_DIR/$key.refused"
         warn "$key: a part was refused as looking like a secret; it is not stored"
         sent_through=$((sent_through+1));;
      *) break;;   # store unreachable: stop here so that the next run goes on from this part
    esac
  done < <(tail -n +$((last+1)) "$chunk.u")
  # Advance ONLY past units that were actually stored. All stored: move the offset past
  # the chunk. Store unreachable mid-chunk: keep the offset and remember how many units
  # of it are done (keys are content-addressed, so a re-send is harmless anyway).
  if [ "$sent_through" -ge "$total" ]; then finish_chunk
  else echo "$sent_through $used" > "$skipf"; fi
  rm -f "$chunk" "$chunk".*
  rmdir "$lockd"
  trap - INT TERM
  echo "$n"
}

# Every helper agent's transcript of one session, at any depth below <session>/subagents/.
helper_files() { [ -d "$1/subagents" ] && find "$1/subagents" -type f -name 'agent-*.jsonl' 2>/dev/null | sort; return 0; }

# harvest_helpers SESSION_DIR SCOPE_HINT SESSION: one count per helper file ("fail" when a step failed).
harvest_helpers() {
  local f m k n line
  helper_files "$1" | while IFS= read -r f; do
    k=$(basename "$f" | tr -c 'a-zA-Z0-9._-' '_')
    [ "$(cat "$STATE_DIR/$k.off" 2>/dev/null)" = "$(wc -c < "$f" | tr -d ' ')" ] && { echo 0; continue; }   # nothing new: no lock, no jq
    m="${f%.jsonl}.meta.json"
    line=$(jq -r "$RDEF"' "HELPER AGENT (" + ((.agentType//"unknown")|tostring) + "): " + ((.description//"")|tostring|redact|gsub("\\s+";" "))' "$m" 2>/dev/null) || line=""
    [ -n "$line" ] || line="HELPER AGENT (unknown):"
    n=$(harvest_file "$f" "$2" "$3" "$line"$'\n') || n=fail
    echo "$n"
  done
}

# --stats: completeness metrics (Prometheus text) read from the saved state alone.
#   byte_coverage = bytes read / bytes in the transcript; turn_coverage = prompts before the
#   offset / all prompts; stalled_files = transcripts with unread bytes whose offset has not
#   moved for HARVEST_STALL_MIN minutes; dlq_lines = bad lines set aside; truncated_turns = 0
#   by construction (no clipping exists; the counter is kept so a regression is visible);
#   refused_parts = parts the store refused as looking like a secret; failed_files = transcripts whose last run stopped at a failed step. Helper transcripts count too.
stats() {
  local tb=0 rb=0 tp=0 rp=0 stalled=0 f k path sz o pt pr x proj
  # Every transcript under the projects tree counts, harvested or not (a file never seen has no
  # .path state; omitting it would report false completeness). Same exclusions as harvest_file.
  while IFS= read -r path; do
    [ -f "$path" ] || continue
    never_stored "$path" && continue
    # A folder that no line of the scopes file matches is not to be stored. With no file at all
    # every transcript counts as unread.
    if [ -z "${PLASMA_MEMORY_SCOPE:-}" ] && scopes_readable; then
      proj=${path#"$PROJECTS"/}; scope_for "${proj%%/*}" >/dev/null || continue
    fi
    k=$(basename "$path" | tr -c 'a-zA-Z0-9._-' '_')
    sz=$(wc -c < "$path" | tr -d ' '); o=$(cat "$STATE_DIR/$k.off" 2>/dev/null || echo 0)
    case "$o" in ''|*[!0-9]*) o=0;; esac; [ "$o" -gt "$sz" ] && o=$sz
    tb=$((tb+sz)); rb=$((rb+o))
    pt=$(prompt_lines "$path" | wc -l | tr -d ' '); pr=$(head -c "$o" "$path" | { prompt_lines /dev/stdin; } | wc -l | tr -d ' ')
    tp=$((tp+pt)); rp=$((rp+pr))
    if [ "$o" -lt "$sz" ] && { [ ! -f "$STATE_DIR/$k.off" ] || [ -n "$(find "$STATE_DIR/$k.off" -mmin +"${HARVEST_STALL_MIN:-60}" 2>/dev/null)" ]; }; then stalled=$((stalled+1)); fi
  done < <(ls -d "$PROJECTS"/*/*.jsonl 2>/dev/null; for f in "$PROJECTS"/*/*/; do helper_files "${f%/}"; done)
  local ff=0; for x in "$STATE_DIR"/*.fail; do [ -f "$x" ] && ff=$((ff+1)); done
  local dl=0; for x in "$DLQ_DIR"/*.n; do [ -f "$x" ] && dl=$((dl+$(cat "$x"))); done
  local tr=0; for x in "$STATE_DIR"/*.trunc; do [ -f "$x" ] && tr=$((tr+$(cat "$x"))); done
  local rf=0; for x in "$STATE_DIR"/*.refused; do [ -f "$x" ] && rf=$((rf+$(cat "$x"))); done
  awk -v tb="$tb" -v rb="$rb" -v tp="$tp" -v rp="$rp" -v st="$stalled" -v dl="$dl" -v tr="$tr" -v ff="$ff" -v rf="$rf" 'BEGIN{
    printf "harvest_byte_coverage %.6f\nharvest_turn_coverage %.6f\nharvest_unread_bytes %d\nharvest_stalled_files %d\nharvest_dlq_lines %d\nharvest_truncated_turns %d\nharvest_failed_files %d\nharvest_refused_parts %d\n",
      (tb?rb/tb:1),(tp?rp/tp:1),tb-rb,st,dl,tr,ff,rf}'
}

if [ "${1:-}" = "--stats" ]; then stats; exit 0; fi
if [ "${1:-}" = "--all" ]; then
  if [ "${2:-}" = "--background" ]; then
    nohup bash "$SELF" --all >/dev/null 2>&1 &
    exit 0
  fi
  total=0; nfiles=0; nsent=0; nidle=0; nfail=0
  for dir in "$PROJECTS"/*/; do
    [ -d "$dir" ] || continue
    for f in "$dir"*.jsonl; do
      [ -f "$f" ] || continue
      nfiles=$((nfiles+1)); frc=0
      n=$(harvest_file "$f" "$(basename "$dir")" "$(basename "$f" .jsonl)") || frc=$?
      if [ "$frc" != 0 ]; then nfail=$((nfail+1)); warn "$(basename "$f"): harvest_file exited $frc"; fi
      case "${n:-}" in ''|*[!0-9]*) n=0;; esac
      if [ "$n" -gt 0 ]; then nsent=$((nsent+1)); else nidle=$((nidle+1)); fi
      total=$((total + n))
    done
    for d in "$dir"*/; do
      [ -d "${d}subagents" ] || continue
      while IFS= read -r n; do
        nfiles=$((nfiles+1))
        case "$n" in fail) nfail=$((nfail+1)); n=0;; ''|*[!0-9]*) n=0;; esac
        if [ "$n" -gt 0 ]; then nsent=$((nsent+1)); else nidle=$((nidle+1)); fi
        total=$((total + n))
      done < <(harvest_helpers "${d%/}" "$(basename "$dir")" "$(basename "$d")")
    done
  done
  nsf=0; [ -f "$SENDFAIL_F" ] && { nsf=$(wc -l < "$SENDFAIL_F" | tr -d ' '); rm -f "$SENDFAIL_F"; }
  nfail=$((nfail+nsf))
  warn "files=$nfiles sent=$nsent idle=$nidle failed=$nfail projects=$PROJECTS state=$STATE_DIR"
  echo "harvested $total new episode(s)"
else
  hook=$(cat)
  # The hook returns at once; the harvest runs detached, so the hook timeout can never
  # cut it. HARVEST_FOREGROUND=1 (tests, debugging) keeps it inline. A busy lock defers the
  # work to the next run: the offset only moves when a chunk is stored.
  if [ -z "${HARVEST_FOREGROUND:-}" ]; then
    HARVEST_FOREGROUND=1 nohup bash "$SELF" <<<"$hook" >/dev/null 2>&1 &
    exit 0
  fi
  file=$(jq -r '.transcript_path // empty' <<<"$hook" 2>/dev/null)
  sess=$(jq -r '.session_id // empty' <<<"$hook" 2>/dev/null)
  cwd=$(jq -r '.cwd // empty' <<<"$hook" 2>/dev/null)
  [ -z "$file" ] && exit 0
  n=$(harvest_file "$file" "${cwd:-$file}" "${sess:-$(basename "$file" .jsonl)}")
  harvest_helpers "${file%.jsonl}" "${cwd:-$file}" "${sess:-$(basename "$file" .jsonl)}" >/dev/null
  [ -n "${HARVEST_DEBUG:-}" ] && echo "harvested ${n:-0} episode(s)" >&2
  exit 0
fi
