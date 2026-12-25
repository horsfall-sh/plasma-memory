#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copyright 2026 James Horsfall
#
# Runs a SessionStart brief hook (stdin = hook JSON) and cuts its text at 1500 bytes, so that a
# brief cannot fill a session's context. Usage: brief-cap.sh CMD [ARGS...]. Any failure gives an
# empty text; it never holds a session back.
set -u
cap=1500
in=$(cat)
raw=$(printf '%s' "$in" | "$@" 2>/dev/null) || raw=""
txt=$(printf '%s' "$raw" | jq -r '.hookSpecificOutput.additionalContext // empty' 2>/dev/null) || txt=""
txt=$(printf '%s' "$txt" | head -c "$cap" | iconv -c -f UTF-8 -t UTF-8 2>/dev/null)
jq -nc --arg c "$txt" '{hookSpecificOutput:{hookEventName:"SessionStart",additionalContext:$c}}'
