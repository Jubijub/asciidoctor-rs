#!/usr/bin/env bash
# Fast-forward the sibling clones (spec, TCK, reference implementations, docs)
# to upstream main and show what changed. Refuses to touch a clone that has
# local changes or is not on main. Run the TCK and `cargo test` afterwards.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
clones=(asciidoc-lang asciidoc-tck asciidoctor asciidoctor-pdf asciidoctor-epub3 asciidoctor.js asciidoctor.org asciidoctor-vscode)

for name in "${clones[@]}"; do
  dir="$root/$name"
  echo "== $name"
  if [ ! -d "$dir/.git" ]; then
    echo "   missing: $dir (see docs/setup.adoc)"
    continue
  fi
  branch="$(git -C "$dir" rev-parse --abbrev-ref HEAD)"
  if [ "$branch" != main ]; then
    echo "   skipped: on branch $branch, not main"
    continue
  fi
  if [ -n "$(git -C "$dir" status --porcelain)" ]; then
    echo "   skipped: has local changes"
    continue
  fi
  before="$(git -C "$dir" rev-parse HEAD)"
  git -C "$dir" pull --ff-only --quiet origin main
  after="$(git -C "$dir" rev-parse HEAD)"
  if [ "$before" = "$after" ]; then
    echo "   up to date at $(git -C "$dir" log -1 --format='%h %cs')"
  else
    echo "   $(git -C "$dir" rev-list --count "$before..$after") new commits, now at $(git -C "$dir" log -1 --format='%h %cs')"
    git -C "$dir" log --format='   %h %cs %s' "$before..$after" | head -20
    git -C "$dir" diff --stat "$before" "$after" | tail -1 | sed 's/^/  /'
  fi
done
