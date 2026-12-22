#!/usr/bin/env python3
"""Compares the HTML asciidoctor-rs gives with Asciidoctor (Ruby)'s.

Both convert every .adoc of the sibling clones as files (`Asciidoctor.convert_file`) (embedded, as `asciidoctor -s` does; with
--standalone, whole documents), in the `safe` mode, from the document's directory.

    scripts/compare-html-with-ruby.py                # the corpus
    scripts/compare-html-with-ruby.py --standalone
    scripts/compare-html-with-ruby.py --tests        # the AsciiDoc inputs of Asciidoctor's tests
    scripts/compare-html-with-ruby.py --only docs/modules/blocks   # paths containing this
    scripts/compare-html-with-ruby.py --xhtml        # the xhtml5 backend (htmlsyntax=xml)
    scripts/compare-html-with-ruby.py --docbook      # the docbook5 backend
    scripts/compare-html-with-ruby.py ~/notes doc.adoc   # these files and folders instead

Before comparing, numeric character references are decoded on both sides: Asciidoctor writes
`&#8217;` where asciidoctor-rs writes `’`, which HTML shows the same. `reproducible` is set,
so that neither writes the time of conversion.

Differences go to target/compare-html/<set>.json, each with the first differing line of
both outputs. Builds asciidoctor-rs first (release).
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
RS = REPO / "target/release/asciidocrs"
CLONES = ["asciidoc-lang", "asciidoc-tck", "asciidoctor", "asciidoctor.js", "asciidoctor.org"]

RUBY = r"""
require 'json'
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'lib')
require 'asciidoctor'
standalone = ARGV[1] == 'standalone'
backend = ARGV[2]
out = {}
JSON.parse($stdin.read).each do |path|
  begin
    Asciidoctor::LoggerManager.logger = Logger.new(nil)
    out[path] = Asciidoctor.convert_file(path, safe: :safe, to_file: false, backend: backend,
      standalone: standalone, attributes: { 'reproducible' => '' })
  rescue Exception => e
    out[path] = "ERROR: #{e.class}"
  end
end
puts JSON.generate(out)
"""

# the inputs of Asciidoctor's test suite: strings, converted from the test directory
RUBY_TESTS = r"""
require 'json'
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'lib')
require 'asciidoctor'
standalone = ARGV[1] == 'standalone'
backend = ARGV[2]
out = {}
Dir.chdir File.join(ARGV[0], 'test')
JSON.parse($stdin.read).each do |label, contents|
  begin
    Asciidoctor::LoggerManager.logger = Logger.new(nil)
    out[label] = Asciidoctor.convert(contents, safe: :safe, standalone: standalone, backend: backend,
      base_dir: Dir.pwd, attributes: { 'reproducible' => '' }).to_s
  rescue Exception => e
    out[label] = "ERROR: #{e.class}"
  end
end
puts JSON.generate(out)
"""

# html5, or xhtml5 with --xhtml, docbook5 with --docbook
BACKEND = "html5"

CHAR_REF = re.compile(r"&#(x[0-9a-fA-F]+|[0-9]+);")


def normalize(html):
    def decode(m):
        body = m.group(1)
        code = int(body[1:], 16) if body.startswith("x") else int(body)
        # keep the references that stand for markup characters
        return m.group(0) if chr(code) in "<>&" else chr(code)
    return CHAR_REF.sub(decode, html)


def corpus(only):
    for clone in CLONES:
        for path in sorted((WORKSPACE / clone).rglob("*")):
            if path.suffix in (".adoc", ".asciidoc", ".asc") and "node_modules" not in path.parts:
                if only and only not in str(path):
                    continue
                try:
                    path.read_text()
                    yield path
                except (UnicodeDecodeError, OSError):
                    pass


def ruby(paths, standalone):
    chunks = [paths[i::8] for i in range(8)]

    def run(chunk):
        result = subprocess.run(
            ["ruby", "-e", RUBY, str(WORKSPACE / "asciidoctor"),
             "standalone" if standalone else "embedded", BACKEND],
            input=json.dumps([str(p) for p in chunk]), capture_output=True, text=True)
        return json.loads(result.stdout or "{}")

    out = {}
    with ThreadPoolExecutor(8) as pool:
        for part in pool.map(run, chunks):
            out.update(part)
    return out


def rust(path, standalone):
    # safe, as Ruby is run here
    cmd = [str(RS), "-o", "-", "-a", "reproducible", "-S", "safe", "-b", BACKEND]
    if not standalone:
        cmd.append("-s")
    try:
        result = subprocess.run(cmd + [str(path)], capture_output=True, text=True, timeout=60)
        return result.stdout.removesuffix("\n") if result.returncode == 0 else f"ERROR: {result.stderr}"
    except subprocess.TimeoutExpired:
        return "ERROR: timeout"


def test_inputs():
    out = subprocess.run(
        ["ruby", str(REPO / "scripts/extract-ruby-test-inputs.rb")],
        capture_output=True, text=True, check=True,
    ).stdout
    return [(f"{i['file']}:{i['line']}", i["contents"]) for i in json.loads(out)]


def ruby_tests(cases, standalone):
    chunks = [cases[i::8] for i in range(8)]

    def run(chunk):
        result = subprocess.run(
            ["ruby", "-e", RUBY_TESTS, str(WORKSPACE / "asciidoctor"),
             "standalone" if standalone else "embedded", BACKEND],
            input=json.dumps(chunk), capture_output=True, text=True)
        return json.loads(result.stdout or "{}")

    out = {}
    with ThreadPoolExecutor(8) as pool:
        for part in pool.map(run, chunks):
            out.update(part)
    return out


def rust_test(contents, standalone):
    # safe, as Ruby is run here
    cmd = [str(RS), "-o", "-", "-a", "reproducible", "-S", "safe", "-b", BACKEND] + ([] if standalone else ["-s"]) + ["-"]
    try:
        result = subprocess.run(cmd, input=contents, capture_output=True, text=True, timeout=60,
                                cwd=WORKSPACE / "asciidoctor/test")
        return result.stdout.removesuffix("\n") if result.returncode == 0 else f"ERROR: {result.stderr}"
    except subprocess.TimeoutExpired:
        return "ERROR: timeout"


def first_difference(a, b):
    la, lb = a.split("\n"), b.split("\n")
    for k, (x, y) in enumerate(zip(la, lb)):
        if x != y:
            return k + 1, x, y
    k = min(len(la), len(lb))
    return k + 1, "\n".join(la[k:k + 3]), "\n".join(lb[k:k + 3])


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--standalone", action="store_true")
    parser.add_argument("--only", help="only the documents whose path contains this")
    parser.add_argument("paths", nargs="*", help="files or folders to compare (default: the clones)")
    parser.add_argument("--tests", action="store_true",
                        help="the AsciiDoc inputs of Asciidoctor's test suite, not the corpus")
    parser.add_argument("--xhtml", action="store_true", help="the xhtml5 backend")
    parser.add_argument("--docbook", action="store_true", help="the docbook5 backend")
    args = parser.parse_args()
    global BACKEND
    BACKEND = "docbook5" if args.docbook else "xhtml5" if args.xhtml else "html5"
    variant = {"html5": "", "xhtml5": "-xhtml", "docbook5": "-docbook"}[BACKEND]
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-html"], cwd=REPO, check=True)
    if args.tests:
        cases = [c for c in test_inputs() if not args.only or args.only in c[0]]
        rb = ruby_tests(cases, args.standalone)
        with ThreadPoolExecutor(8) as pool:
            rs = list(pool.map(lambda c: rust_test(c[1], args.standalone), cases))
        diffs = []
        for (label, contents), b in zip(cases, rs):
            a = normalize(rb.get(label, "ERROR: missing"))
            b = normalize(b)
            if a != b:
                line, ruby_line, rs_line = first_difference(a, b)
                diffs.append({"case": label, "contents": contents, "line": line,
                              "ruby": ruby_line, "rs": rs_line})
        out_dir = REPO / "target/compare-html"
        out_dir.mkdir(parents=True, exist_ok=True)
        out = out_dir / f"tests-{'standalone' if args.standalone else 'embedded'}{variant}.json"
        out.write_text(json.dumps(diffs, indent=1, ensure_ascii=False))
        print(f"{len(cases) - len(diffs)} of {len(cases)} identical"
              f" (differences in {out.relative_to(REPO)})")
        return
    if args.paths:
        paths = []
        for given in map(pathlib.Path, args.paths):
            found = sorted(given.rglob("*")) if given.is_dir() else [given]
            paths += [p.resolve() for p in found
                      if p.suffix in (".adoc", ".asciidoc", ".asc", ".ad") and ".git" not in p.parts]
    else:
        paths = list(corpus(args.only))
    rb = ruby(paths, args.standalone)
    with ThreadPoolExecutor(8) as pool:
        rs = dict(zip(paths, pool.map(lambda p: rust(p, args.standalone), paths)))
    diffs = []
    for path in paths:
        a, b = normalize(rb.get(str(path), "ERROR: missing")), normalize(rs[path])
        if a != b:
            line, ruby_line, rs_line = first_difference(a, b)
            shown = path.relative_to(WORKSPACE) if path.is_relative_to(WORKSPACE) else path
            diffs.append({"path": str(shown), "line": line,
                          "ruby": ruby_line, "rs": rs_line})
    out_dir = REPO / "target/compare-html"
    out_dir.mkdir(parents=True, exist_ok=True)
    out = out_dir / f"{'standalone' if args.standalone else 'embedded'}{variant}.json"
    out.write_text(json.dumps(diffs, indent=1, ensure_ascii=False))
    print(f"{len(paths) - len(diffs)} of {len(paths)} identical"
          f" (differences in {out.relative_to(REPO)})")


if __name__ == "__main__":
    sys.exit(main())
