#!/bin/sh
# A scripted feed decider for the demo, standing in for a model: it links
# every post it is given to every open task. No model, no network.
#
# The helper's document is one line of JSON with sorted keys, so
# `"tasks":` splits the posts from the tasks; text inside them is escaped
# and cannot match.
set -eu
doc="$(cat)"
ids() { grep -o '"id":"[a-z]*_[0-9a-z]*"' | cut -d'"' -f4; }
posts="$(printf '%s' "$doc" | sed 's/"tasks":.*//' | ids)"
tasks="$(printf '%s' "$doc" | sed 's/.*"tasks"://' | ids)"
sep=""
printf '{"links":['
for p in $posts; do
  for t in $tasks; do
    printf '%s{"post":"%s","task":"%s","reason":"the demo links every post"}' "$sep" "$p" "$t"
    sep=","
  done
done
printf ']}\n'
