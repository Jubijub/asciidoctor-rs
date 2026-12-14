#!/usr/bin/env bash
# Queues a commit without making it, for when nobody is at the desk to sign: snapshots the
# given paths (default: every change) as they are now into a patch, next to its message.
# Later changes to the same files don't leak into it. `scripts/commit-queue.sh` makes the
# queued commits, in order, once the hardware key is at hand.
#
#   scripts/queue-commit.sh <message-file> [path...]
set -euo pipefail

repo="$(git rev-parse --show-toplevel)"
queue="$repo/target/commit-queue"
msg="${1:?usage: queue-commit.sh <message-file> [path...]}"
shift
mkdir -p "$queue"

export GIT_INDEX_FILE="$queue/index"
if [ ! -f "$queue/base" ]; then
  git -C "$repo" rev-parse HEAD > "$queue/base"
  git -C "$repo" read-tree HEAD
  git -C "$repo" write-tree > "$queue/last-tree"
fi
last="$(cat "$queue/last-tree")"
if [ $# -eq 0 ]; then
  git -C "$repo" add -A
else
  git -C "$repo" add -A -- "$@"
fi
tree="$(git -C "$repo" write-tree)"
if [ "$tree" = "$last" ]; then
  echo "nothing to queue" >&2
  exit 1
fi
n=$(( $(find "$queue" -name '*.patch' | wc -l) + 1 ))
name="$(printf '%02d' "$n")"
git -C "$repo" diff --binary "$last" "$tree" > "$queue/$name.patch"
cp "$msg" "$queue/$name.msg"
echo "$tree" > "$queue/last-tree"
echo "queued $name: $(head -1 "$msg")"
git -C "$repo" diff --stat "$last" "$tree" | tail -1
