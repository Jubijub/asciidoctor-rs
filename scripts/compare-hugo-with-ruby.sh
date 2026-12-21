#!/bin/sh
# Builds the Hugo site of crates/asciidocrs-html/fixtures/hugo-site twice, with Asciidoctor (Ruby,
# from ../asciidoctor) and with asciidoctor-rs as the `asciidoctor` Hugo runs, and compares
# the two sites. Needs hugo and ruby.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cargo build --release -q -p asciidocrs-html --manifest-path "$repo/Cargo.toml"
mkdir -p "$work/bin-rs" "$work/bin-rb"
printf '#!/bin/sh\nexec "%s" "$@"\n' "$repo/target/release/asciidocrs" > "$work/bin-rs/asciidoctor"
printf '#!/bin/sh\nexec ruby -I "%s/lib" "%s/bin/asciidoctor" "$@"\n' "$repo/../asciidoctor" "$repo/../asciidoctor" > "$work/bin-rb/asciidoctor"
chmod +x "$work/bin-rs/asciidoctor" "$work/bin-rb/asciidoctor"
cp -R "$repo/crates/asciidocrs-html/fixtures/hugo-site" "$work/site"
for v in rb rs; do
  (cd "$work/site" && PATH="$work/bin-$v:$PATH" hugo --quiet -d "$work/public-$v")
done
if diff -r "$work/public-rb" "$work/public-rs"; then
  echo "the sites are identical ($(find "$work/public-rs" -type f | wc -l | tr -d ' ') files)"
else
  echo "the sites differ"
  exit 1
fi
