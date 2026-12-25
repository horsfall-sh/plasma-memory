#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
"""Compare what harvest.sh stored with the transcripts themselves. Prints counts only, never text.

  harvest_coverage.py replay PROJECT_DIR SESSION [--hours H] [--cuts N] [--seed S] [--harvest PATH] [--drop N]

Copies the session's transcript (its last H hours, or all of it) and its helper transcripts into a private
temporary home, grows the copy in N steps that end at random bytes, and runs harvest.sh after each step the way
the Stop hook does, with a stand-in for curl that keeps every request body. Nothing is sent anywhere, and the
source files are only read. Then it reads the transcript on its own (this parser shares no code with harvest.sh)
and looks for every piece of every turn in the stored episodes.

  missing  the turn's prompt is not stored in its place (turns are looked for in order)
  cut      the prompt is stored, but a text, an added message or a tool call of the turn is not
--drop N leaves out every Nth stored body before the comparison: a control that must report a loss.
Exit 0 only when nothing is missing or cut.
"""
import argparse, bisect, datetime, glob, json, os, random, re, shutil, subprocess, sys, tempfile, time

RED = "[REDACTED]"
RULES = [
    (re.compile(r"(?i)(authorization:\s*)(bearer|basic)\s+[A-Za-z0-9._~+/=-]+"), r"\1" + RED),
    (re.compile(r"(?i)\bbearer\s+[A-Za-z0-9._~+/=-]{16,}"), "Bearer " + RED),
    (re.compile(r"\b(sk-[A-Za-z0-9_-]{16,}|sk-ant-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}"
                r"|xox[abprs]-[A-Za-z0-9-]{10,}|glpat-[A-Za-z0-9_-]{16,})"), RED),
    (re.compile(r"\bAKIA[0-9A-Z]{16}\b"), RED),
    (re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----"), "[REDACTED PRIVATE KEY]"),
    # name=value, JSON too; a quoted value goes up to its closing quote
    (re.compile(
        r"""(?i)((?:password|passwd|secret|token|api[_-]?key)(?:[_-]?(?:access|key|value|base))*"""
        r"""\\*["']?\s*[=:]+>?\s*)(?:"""
        r"""\\+"(?!\s)[^"\n]*"|\\+'(?!\s)[^'\n]*'"""
        r"""|"(?!\s)[^"\\\n]*(?:\\.[^"\\\n]*)*"|'(?!\s)[^'\\\n]*(?:\\.[^'\\\n]*)*'"""
        r"""|\\*["']?[^\s"',;]+)"""), r"\1" + RED),
]


def redact(s):
    for rx, to in RULES:
        s = rx.sub(to, s)
    return s


def text(c):
    if isinstance(c, str):
        return c
    return "\n".join(b.get("text", "") for b in c or [] if isinstance(b, dict) and b.get("type") == "text")


def call_line(b):
    n, i = b.get("name", ""), b.get("input") or {}
    if n == "Bash":
        return (i.get("command") or "").split("\n")[0]
    return n + " " + (i.get("file_path") or "") if n in ("Edit", "Write") else n


def turns(path):
    """[prompt or None, [pieces]] per turn. None: text before the file's first prompt."""
    out, bad = [[None, []]], 0
    for raw in open(path, "rb"):
        if not raw.endswith(b"\n"):
            break
        try:
            e = json.loads(raw)
        except ValueError:
            bad += 1
            continue
        if not isinstance(e, dict):
            bad += 1
            continue
        kind, c = e.get("type"), (e.get("message") or {}).get("content")
        if kind == "user" and not e.get("isCompactSummary"):
            if text(c).strip("\n"):
                out.append([text(c), []])
        elif kind == "attachment" and e["attachment"].get("type") == "queued_command":
            out[-1][1].append(text(e["attachment"].get("prompt")))
        elif kind == "assistant":
            out[-1][1].append(text(c))
            if isinstance(c, list):
                out[-1][1] += [call_line(b) for b in c if b.get("type") == "tool_use"]
    for t in out:
        t[1] = [redact(p) for p in t[1] if p]
    return [t for t in out if t[0] is not None or t[1]], bad


def stored(d, drop):
    """episode texts in the order sent, with numbered parts put together again"""
    names = sorted(os.listdir(d))
    if drop:
        names = [n for i, n in enumerate(names, 1) if i % drop]
    out = []
    for n in names:
        t = json.load(open(os.path.join(d, n)))["params"]["arguments"]["text"]
        m = re.match(r"\[PART (\d+)/\d+\]\n", t)
        if m and int(m.group(1)) > 1 and out:
            out[-1] += t[m.end():]
        else:
            out.append(t[m.end():] if m else t)
    return out


def compare(want, eps):
    missing = cut = at = 0
    for prompt, pieces in want:
        if prompt is None:
            i = end = at
            if end < len(eps) and eps[end].startswith("PROMPT: (none in this record)"):
                end += 1
        else:
            head = "PROMPT: " + redact(prompt)
            i = next((k for k in range(at, len(eps)) if eps[k].startswith(head)), None)
            if i is None:
                missing += 1
                continue
            end = i + 1
        while end < len(eps) and eps[end].startswith("CONTINUATION of a turn"):
            end += 1
        body = "\n".join(eps[i:end])
        at = end
        cut += any(p not in body for p in pieces)
    return missing, cut


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["replay"])
    ap.add_argument("project")
    ap.add_argument("session")
    ap.add_argument("--hours", type=float, default=0)
    ap.add_argument("--cuts", type=int, default=60)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--drop", type=int, default=0)
    ap.add_argument("--harvest", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "harvest.sh"))
    a = ap.parse_args()
    os.umask(0o077)
    src = os.path.join(a.project, a.session + ".jsonl")
    since = ""
    if a.hours:
        since = (datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(hours=a.hours)).strftime("%Y-%m-%dT%H:%M:%S")
    tmp = tempfile.mkdtemp(prefix="harvest-cov-")
    try:
        proj = os.path.join(tmp, "home/.claude/projects/p")
        bodies, stub = os.path.join(tmp, "b"), os.path.join(tmp, "bin")
        for d in (proj, bodies, stub):
            os.makedirs(d)
        with open(os.path.join(stub, "curl"), "w") as f:
            f.write('#!/bin/sh\ncat > "$COV_BODIES/$(date +%s%N).json"\necho "episode stored — scope=cov"\n')
        os.chmod(os.path.join(stub, "curl"), 0o700)
        env = dict(os.environ, HOME=os.path.join(tmp, "home"), PATH=stub + ":" + os.environ["PATH"], PLASMA_MEMORY_TOKEN="t",
                   PLASMA_MEMORY_SCOPE="cov", PLASMA_MEMORY_SCOPES=os.devnull,
                   PLASMA_MEMORY_URL="http://stand-in.invalid/", COV_BODIES=bodies, HARVEST_FOREGROUND="1")
        dst = os.path.join(proj, a.session + ".jsonl")
        full, on = os.path.join(tmp, "full"), not since
        with open(src, "rb") as i, open(full, "wb") as o:
            for raw in i:
                if not on:
                    m = re.search(rb'"timestamp":"([0-9T:-]{19})', raw)
                    on = bool(m) and m.group(1).decode() >= since
                if on:
                    o.write(raw)
        size = os.path.getsize(full)
        rnd = random.Random(a.seed)
        points = sorted({rnd.randrange(1, size) for _ in range(a.cuts)} | {size}) if size > 1 else [size]
        hook = json.dumps({"transcript_path": dst, "session_id": a.session, "cwd": "/x"}).encode()

        def run():
            subprocess.run(["bash", a.harvest], input=hook, env=env, check=True, stdout=subprocess.DEVNULL)

        helpers, still_open = [], 0
        for h in sorted(glob.glob(os.path.join(a.project, a.session, "subagents", "**", "agent-*.jsonl"), recursive=True)):
            if since and datetime.datetime.fromtimestamp(os.path.getmtime(h), datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S") < since:
                continue
            to = os.path.join(proj, a.session, os.path.relpath(h, os.path.join(a.project, a.session)))
            os.makedirs(os.path.dirname(to), exist_ok=True)
            for x in (h, h[:-6] + ".meta.json"):
                if os.path.exists(x):
                    shutil.copy2(x, to if x == h else to[:-6] + ".meta.json")   # keeps the time: idle helpers count as ended
            if ended(to):
                helpers.append(to)
            else:
                still_open += 1
        pos = 0
        with open(full, "rb") as i:
            for p in points:
                with open(dst, "ab") as o:
                    left = p - pos
                    while left:
                        b = i.read(min(left, 1 << 20))
                        o.write(b)
                        left -= len(b)
                pos = p
                run()
        offs = glob.glob(os.path.join(tmp, "home/.claude/plasma-memory-state", a.session + "*.off"))
        last = -1
        while offs and int(open(offs[0]).read()) != last:   # more than one read cap may be left
            last = int(open(offs[0]).read())
            run()
        eps = stored(bodies, a.drop)
        main_eps = [t for t in eps if not t.startswith("HELPER AGENT")]
        help_eps = [t for t in eps if t.startswith("HELPER AGENT")]
        want, bad = turns(dst)
        missing, cut = compare(want, main_eps)
        hm = 0
        for h in helpers:
            ht, _ = turns(h)
            if any(p is not None for p, _ in ht):
                ht = [t for t in ht if t[0] is not None]   # text before a helper's task is its parent's
            for prompt, _ in ht:
                texts = final(h, prompt)
                need = ["PROMPT: " + redact(prompt)] if prompt is not None else []
                need += [redact(texts)] if texts else []
                if need and not any(all(x in t for x in need) for t in help_eps):
                    hm += 1
        print("turns=%d missing=%d cut=%d helpers=%d helper_turns_missing=%d helpers_still_open=%d episodes=%d runs=%d bad_lines=%d bytes=%d"
              % (len(want), missing, cut, len(helpers), hm, still_open, len(eps), len(points), bad, size))
        return 0 if want and not (missing or cut or hm) else 1
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def ended(path):
    """a helper that gave its final answer, or has not written for an hour"""
    last = None
    for raw in open(path, "rb"):
        try:
            e = json.loads(raw)
        except ValueError:
            continue
        if isinstance(e, dict) and e.get("type") in ("user", "assistant"):
            last = e
    if last and last["type"] == "assistant" and last["message"].get("stop_reason") not in (None, "tool_use"):
        return True
    return time.time() - os.path.getmtime(path) > 61 * 60


def final(path, prompt):
    """the last answer text of the (last) turn that starts with this prompt"""
    cur, seen, ans = None, prompt is None, ""
    for raw in open(path, "rb"):
        try:
            e = json.loads(raw)
        except ValueError:
            continue
        if not isinstance(e, dict):
            continue
        c = (e.get("message") or {}).get("content")
        if e.get("type") == "user" and not e.get("isCompactSummary") and text(c).strip("\n"):
            cur = text(c)
            seen = cur == prompt
            if seen:
                ans = ""
        elif e.get("type") == "assistant" and seen and text(c):
            ans = text(c)
    return ans


if __name__ == "__main__":
    sys.exit(main())
