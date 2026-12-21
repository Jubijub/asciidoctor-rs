#!/usr/bin/env python3
"""Compares the man pages asciidocrs gives (`-b manpage`) with Asciidoctor (Ruby)'s.

The cases: the documents of the sibling clones with `:doctype: manpage`, and the inputs of
Asciidoctor's `test/manpage_test.rb` (extracted by scripts/extract-ruby-test-inputs.rb), each
body after the test's `SAMPLE_MANPAGE_HEADER` as the tests put it. Both convert with
`doctype: manpage`, `backend: manpage` and `reproducible`. Differences go to
target/compare-manpage/differences.json, with the first differing line of both.

    scripts/compare-manpage-with-ruby.py
"""
import json
import pathlib
import subprocess
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
RS = REPO / "target/release/asciidocrs"

HEADER = """= command (1)
Author Name
:doctype: manpage
:man manual: Command Manual
:man source: Command 1.2.3

== NAME

command - does stuff

== SYNOPSIS

*command* [_OPTION_]... _FILE_...

== DESCRIPTION
"""

RUBY = r"""
require 'json'
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'lib')
require 'asciidoctor'
out = {}
JSON.parse($stdin.read).each do |label, contents, dir|
  begin
    Asciidoctor::LoggerManager.logger = Logger.new(nil)
    out[label] = Asciidoctor.convert(contents, safe: :unsafe, standalone: true, backend: 'manpage',
      doctype: 'manpage', base_dir: dir, attributes: { 'reproducible' => '' }).to_s
  rescue Exception => e
    out[label] = "ERROR: #{e.class}: #{e.message}"
  end
end
puts JSON.generate(out)
"""


def cases():
    found = []
    for clone in ["asciidoctor", "asciidoctor-pdf", "asciidoctor.js", "asciidoctor.org", "asciidoc-lang"]:
        for path in sorted((WORKSPACE / clone).rglob("*.adoc")):
            if "node_modules" in path.parts:
                continue
            try:
                text = path.read_text()
            except (UnicodeDecodeError, OSError):
                continue
            if ":doctype: manpage" in text:
                found.append((str(path.relative_to(WORKSPACE)), text, str(path.parent)))
    extracted = subprocess.run(
        ["ruby", str(REPO / "scripts/extract-ruby-test-inputs.rb"), str(WORKSPACE / "asciidoctor/test")],
        capture_output=True, text=True, check=True).stdout
    test_dir = str(WORKSPACE / "asciidoctor/test")
    for item in json.loads(extracted):
        if item["file"] != "manpage_test.rb":
            continue
        body = item["contents"]
        text = body if body.lstrip().startswith("=") else HEADER + "\n" + body
        found.append((f"manpage_test.rb:{item['line']}", text, test_dir))
    return found


def ruby(all_cases):
    chunks = [all_cases[i::8] for i in range(8)]

    def run(chunk):
        result = subprocess.run(["ruby", "-e", RUBY, str(WORKSPACE / "asciidoctor")],
                                input=json.dumps(chunk), capture_output=True, text=True)
        return json.loads(result.stdout or "{}")

    out = {}
    with ThreadPoolExecutor(8) as pool:
        for part in pool.map(run, chunks):
            out.update(part)
    return out


def rust(case):
    _, text, directory = case
    result = subprocess.run(
        [str(RS), "-b", "manpage", "-d", "manpage", "-a", "reproducible", "-B", directory, "-o", "-", "-"],
        input=text, capture_output=True, text=True, timeout=60)
    return result.stdout.removesuffix("\n") if result.returncode == 0 else f"ERROR: {result.stderr.strip()}"


def first_difference(a, b):
    la, lb = a.split("\n"), b.split("\n")
    for k, (x, y) in enumerate(zip(la, lb)):
        if x != y:
            return k + 1, x, y
    k = min(len(la), len(lb))
    return k + 1, "\n".join(la[k:k + 3]), "\n".join(lb[k:k + 3])


def main():
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-html"], cwd=REPO, check=True)
    all_cases = cases()
    rb = ruby(all_cases)
    with ThreadPoolExecutor(8) as pool:
        rs = list(pool.map(rust, all_cases))
    diffs = []
    crashes = []
    for case, ours in zip(all_cases, rs):
        theirs = rb.get(case[0], "ERROR: missing")
        if theirs.startswith("ERROR") and ours.startswith("ERROR"):
            continue
        if theirs.startswith("ERROR: NoMethodError"):
            # Asciidoctor itself fails (an empty table): nothing to compare with
            crashes.append(case[0])
            continue
        if theirs != ours:
            line, a, b = first_difference(theirs, ours)
            differing = sum(x != y for x, y in zip(theirs.split("\n"), ours.split("\n")))
            diffs.append({"case": case[0], "line": line, "differing_lines": differing,
                          "ruby": a, "rs": b, "source": case[1]})
    out_dir = REPO / "target/compare-manpage"
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "differences.json").write_text(json.dumps(diffs, indent=1, ensure_ascii=False))
    print(f"{len(all_cases) - len(diffs) - len(crashes)} of {len(all_cases) - len(crashes)} identical"
          f" (differences in target/compare-manpage/differences.json)")
    if crashes:
        print(f"Asciidoctor fails on {len(crashes)}: {', '.join(crashes)}")


if __name__ == "__main__":
    main()
