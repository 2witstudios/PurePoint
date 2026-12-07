#!/bin/bash
# publish.sh <pageId> <file> — replace the whole PageSpace page body with <file> and verify a byte-identical readback.
# replace-lines can leave or add a trailing blank line, so retry with the page's current totalLines until it matches.
set -e
id=$1; f=$2
total() { pagespace pages read "$id" --json | python3 -c 'import json,sys;print(json.load(sys.stdin)["totalLines"])'; }
for try in 1 2 3; do
  if pagespace pages read "$id" --raw | cmp -s - "$f"; then echo "$id: identical"; exit 0; fi
  n=$(total)
  if [ -z "$(pagespace pages read "$id" --raw | tr -d '[:space:]')" ]; then
    pagespace pages replace-lines "$id" --start 1 --file "$f" >/dev/null
  else
    pagespace pages replace-lines "$id" --start 1 --end "$n" --file "$f" >/dev/null
  fi
done
pagespace pages read "$id" --raw | cmp -s - "$f" && echo "$id: identical" || { echo "$id: DIFFERS"; exit 1; }
