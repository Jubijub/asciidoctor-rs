#!/usr/bin/env bash
# Run the AsciiDoc TCK against a reference implementation.
#
# Usage: tck/run-tck.sh <rs|ruby|js|all> [extra asciidoc-tck options, e.g. --tests DIR]
#
# rs is asciidoctor-rs itself (built with cargo first); ruby and js are the reference
# implementations.
#
# Paths default to the sibling checkouts of this repository and can be
# overridden with ASCIIDOC_TCK_DIR, ASCIIDOCTOR_DIR and ASCIIDOCTOR_JS_DIR.
set -euo pipefail
# NOTE: "$@" is written ${@+"$@"} below: macOS ships bash 3.2, where set -u
# rejects an empty "$@" as an unbound variable.

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
workspace=$(cd "$here/../.." && pwd)
export ASCIIDOC_TCK_DIR=${ASCIIDOC_TCK_DIR:-$workspace/asciidoc-tck}
export ASCIIDOCTOR_DIR=${ASCIIDOCTOR_DIR:-$workspace/asciidoctor}
export ASCIIDOCTOR_JS_DIR=${ASCIIDOCTOR_JS_DIR:-$workspace/asciidoctor.js}

impl=${1:?usage: $0 <rs|ruby|js|all> [asciidoc-tck options]}
shift

run() {
  local name=$1 command=$2
  shift 2
  echo "== AsciiDoc TCK: $name"
  node "$ASCIIDOC_TCK_DIR/harness/bin/asciidoc-tck.js" cli --adapter-command "$command" ${@+"$@"}
}

case $impl in
  rs)
    cargo build --quiet --release --manifest-path "$here/../Cargo.toml" -p asciidocrs-tck-adapter
    target_dir=$(cargo metadata --format-version 1 --no-deps --manifest-path "$here/../Cargo.toml" | sed -E 's/.*"target_directory":"([^"]*)".*/\1/')
    run 'asciidoctor-rs' "'$target_dir/release/asciidocrs-tck-adapter'" ${@+"$@"}
    ;;
  ruby) run 'Asciidoctor (Ruby)' "ruby '$here/adapters/asciidoctor-ruby/adapter.rb'" ${@+"$@"} ;;
  js) run 'Asciidoctor.js' "node '$here/adapters/asciidoctor-js/adapter.js'" ${@+"$@"} ;;
  all)
    status=0
    "$0" rs ${@+"$@"} || status=$?
    "$0" ruby ${@+"$@"} || status=$?
    "$0" js ${@+"$@"} || status=$?
    exit $status
    ;;
  *) echo "unknown implementation: $impl (expected rs, ruby, js or all)" >&2; exit 2 ;;
esac
