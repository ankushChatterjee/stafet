#!/bin/sh
# A decider for `stafet helper` that asks a coding-agent CLI.
#
# NOT RUN BY US. Stafet's tests use a scripted decider. Running this calls
# whatever model the CLI is logged in to, which may be billed to you.
#
#   inbox:
#     decider:
#       command: [examples/deciders/coding-agent.sh]
#       env: [ANTHROPIC_API_KEY]   # or whatever the CLI needs; nothing else is passed
#
# The helper writes one JSON document on standard input:
#   {"instructions": "...", "schema": {...}, "input": {...}, "error": "..."?}
# and reads one JSON document from standard output, checked against the
# schema and the input. `error` is there when the last answer was refused.
set -eu
doc="$(cat)"
prompt="$(printf '%s\n\n%s\n\n%s' \
  'Follow `instructions` in this JSON document. Print only one JSON object that matches `schema`, nothing else.' \
  "$doc" \
  'Answer:')"
# Replace with your CLI's non-interactive mode. Examples, untested:
#   claude -p "$prompt" --output-format text
#   codex exec "$prompt"
exec claude -p "$prompt" --output-format text
