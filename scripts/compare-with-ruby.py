#!/usr/bin/env python3
"""Compares the block structure asciidoctor-rs gives with Asciidoctor (Ruby)'s.

Both TCK adapters run on the same documents. The comparison keeps block kinds, nesting,
forms, variants, levels, delimiters and markers; it ignores inline content and locations
(the Ruby adapter has no locations, and inline features are not all implemented yet).

    scripts/compare-with-ruby.py corpus   # every .adoc of the sibling clones
    scripts/compare-with-ruby.py tests    # the inputs of Asciidoctor's test suite
    scripts/compare-with-ruby.py all
    scripts/compare-with-ruby.py --full corpus   # the whole ASG, inline content included

Each document is processed in its own directory, so that its include directives resolve
(the inputs of the test suite in `../asciidoctor/test`, where their fixtures are).

Differences go to target/compare-with-ruby/<set>.json, with both skeletons, so they can be
read one by one. Build the Rust adapter first (tck/run-tck.sh rs does), or pass --build.
"""
import argparse
import json
import pathlib
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
RS = REPO / "target/release/asciidocrs-tck-adapter"
RB = ["ruby", str(REPO / "tck/adapters/asciidoctor-ruby/adapter.rb")]
CLONES = ["asciidoc-lang", "asciidoc-tck", "asciidoctor", "asciidoctor.js", "asciidoctor.org"]
KEYS = ("form", "variant", "level", "delimiter", "marker")


FULL = False


def strip_locations(node):
    if isinstance(node, dict):
        return {k: strip_locations(v) for k, v in node.items() if k != "location"}
    if isinstance(node, list):
        return [strip_locations(v) for v in node]
    return node


def skeleton(node):
    if FULL:
        return strip_locations(node)
    if not isinstance(node, dict):
        return None
    out = {"name": node.get("name")}
    for key in KEYS:
        if key in node:
            out[key] = node[key]
    for key in ("blocks", "items"):
        if key in node:
            out[key] = [skeleton(child) for child in node[key]]
    return out


def corpus():
    for clone in CLONES:
        for path in sorted((WORKSPACE / clone).rglob("*")):
            if path.suffix in (".adoc", ".asciidoc", ".asc") and "node_modules" not in path.parts:
                try:
                    yield str(path.relative_to(WORKSPACE)), path.read_text(), path.parent
                except (UnicodeDecodeError, OSError):
                    pass


def test_inputs():
    out = subprocess.run(
        ["ruby", str(REPO / "scripts/extract-ruby-test-inputs.rb")],
        capture_output=True, text=True, check=True,
    ).stdout
    for i in json.loads(out):
        yield f"{i['file']}:{i['line']}", i["contents"], WORKSPACE / "asciidoctor/test"


def run(cmd, contents, cwd):
    request = json.dumps({"contents": contents, "path": "doc.adoc", "type": "block"})
    try:
        result = subprocess.run(cmd, input=request, capture_output=True, text=True, timeout=60,
                                cwd=cwd)
        return skeleton(json.loads(result.stdout))
    except (json.JSONDecodeError, subprocess.TimeoutExpired) as e:
        return {"error": type(e).__name__}


def compare(case):
    label, contents, cwd = case
    rs, rb = run([str(RS)], contents, cwd), run(RB, contents, cwd)
    return None if rs == rb else {"case": label, "contents": contents, "rs": rs, "ruby": rb}


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("set", choices=["corpus", "tests", "all"])
    parser.add_argument("--build", action="store_true", help="build the Rust adapter first")
    parser.add_argument("-j", "--jobs", type=int, default=8)
    parser.add_argument("--full", action="store_true",
                        help="compare the whole ASG (without locations), not the block structure")
    args = parser.parse_args()
    global FULL
    FULL = args.full
    if args.build:
        subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-tck-adapter"],
                       cwd=REPO, check=True)
    out_dir = REPO / "target/compare-with-ruby"
    out_dir.mkdir(parents=True, exist_ok=True)
    sets = {"corpus": corpus, "tests": test_inputs}
    for name in (["corpus", "tests"] if args.set == "all" else [args.set]):
        cases = list(sets[name]())
        with ThreadPoolExecutor(args.jobs) as pool:
            diffs = [d for d in pool.map(compare, cases) if d]
        out = out_dir / f"{name}{'-full' if FULL else ''}.json"
        out.write_text(json.dumps(diffs, indent=1, ensure_ascii=False))
        print(f"{name}: {len(cases) - len(diffs)} of {len(cases)} identical"
              f" (differences in {out.relative_to(REPO)})")


if __name__ == "__main__":
    sys.exit(main())
