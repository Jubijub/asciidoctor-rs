#!/usr/bin/env bash
# Makes the commits queued by `scripts/queue-commit.sh`, in order, on the current branch.
# Each commit is signed as usual (PIN and touch). The working tree is left alone: only the
# index takes each patch.
set -euo pipefail

repo="$(git rev-parse --show-toplevel)"
queue="$repo/target/commit-queue"
[ -f "$queue/base" ] || { echo "no queued commits"; exit 0; }
if [ "$(git -C "$repo" rev-parse HEAD)" != "$(cat "$queue/base")" ]; then
  echo "HEAD moved since the commits were queued (expected $(cat "$queue/base")); not applying" >&2
  exit 1
fi
if ! git -C "$repo" diff --cached --quiet; then
  echo "the index has staged changes; commit or unstage them first" >&2
  exit 1
fi
for patch in "$queue"/*.patch; do
  msg="${patch%.patch}.msg"
  git -C "$repo" apply --cached "$patch"
  git -C "$repo" commit -q -F "$msg"
  git -C "$repo" log -1 --format='%h %G? %s'
done
if [ "$(git -C "$repo" write-tree)" != "$(cat "$queue/last-tree")" ]; then
  echo "warning: the result differs from the queued snapshot" >&2
fi
rm -rf "$queue"
git -C "$repo" status --short
