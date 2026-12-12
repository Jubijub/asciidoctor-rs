#!/usr/bin/env bash
# Run the AsciiDoc TCK against a reference implementation.
#
# Usage: tck/run-tck.sh <ruby|js|all> [extra asciidoc-tck options, e.g. --tests DIR]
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

impl=${1:?usage: $0 <ruby|js|all> [asciidoc-tck options]}
shift

run() {
  local name=$1 command=$2
  shift 2
  echo "== AsciiDoc TCK: $name"
  node "$ASCIIDOC_TCK_DIR/harness/bin/asciidoc-tck.js" cli --adapter-command "$command" ${@+"$@"}
}

case $impl in
  ruby) run 'Asciidoctor (Ruby)' "ruby '$here/adapters/asciidoctor-ruby/adapter.rb'" ${@+"$@"} ;;
  js) run 'Asciidoctor.js' "node '$here/adapters/asciidoctor-js/adapter.js'" ${@+"$@"} ;;
  all)
    status=0
    "$0" ruby ${@+"$@"} || status=$?
    "$0" js ${@+"$@"} || status=$?
    exit $status
    ;;
  *) echo "unknown implementation: $impl (expected ruby, js or all)" >&2; exit 2 ;;
esac
