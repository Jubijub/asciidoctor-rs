#!/usr/bin/env python3
"""Compares the PDFs asciidoctor-rs gives with asciidoctor-pdf (Ruby)'s.

Converts documents with both (Ruby needs asciidoctor-pdf's gems: prawn, prawn-svg...
installed as user gems, see docs/setup.adoc), then extracts the text of each page with
pdf-reader, as lines (runs grouped by their baseline), and compares:
- the number of pages;
- the text of each page, line by line (spaces ignored);
- how far the lines are from where Ruby puts them (vertical position, in points), and how
  far they start from where Ruby's start (horizontal position).

    scripts/compare-pdf-with-ruby.py [--only PATH_PART] [--limit N] [-a NAME=VALUE]... [FILE...]

With files, compares those instead of the corpus; `-a` sets document attributes in both
(`-a pdf-theme=path/to/theme.yml`).

Differences go to target/compare-pdf/report.json.
"""
import argparse
import json
import pathlib
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
RS = REPO / "target/release/asciidoctor-pdf"
CLONES = ["asciidoc-lang", "asciidoctor", "asciidoctor.org"]

RUBY_CONVERT = r"""
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'asciidoctor/lib')
$LOAD_PATH.unshift File.join(ARGV[0], 'asciidoctor-pdf/lib')
require 'asciidoctor'
require 'asciidoctor/pdf'
Asciidoctor::LoggerManager.logger = Logger.new(nil)
Dir.chdir File.dirname(ARGV[1])
# unsafe, as the CLIs are by default; loaded, then written (`doc.write`)
attrs = { 'reproducible' => '' }
ARGV[3..].each {|a| k, v = a.split '=', 2; attrs[k] = v || '' }
doc = Asciidoctor.load_file File.basename(ARGV[1]), safe: :unsafe, backend: 'pdf', standalone: true,
  attributes: attrs
doc.write doc.convert, ARGV[2]
"""

# the text lines of each page: [[ [y, text], ... ], ...]
RUBY_EXTRACT = r"""
require 'json'
gem 'pdf-reader'
require 'pdf-reader'
out = {}
ARGV.each do |path|
  begin
    reader = PDF::Reader.new path
    out[path] = reader.pages.map do |page|
      receiver = PDF::Reader::PageTextReceiver.new
      page.walk receiver
      lines = {}
      receiver.runs.each do |run|
        y = run.origin.y.round
        (lines[y] ||= []) << [run.origin.x, run.text]
      end
      lines.sort_by {|y, _| -y }.map {|y, runs| [page.height - y, runs.sort_by(&:first).map(&:last).join, runs.map(&:first).min.round(1)] }
    end
  rescue Exception => e
    out[path] = "ERROR: #{e.class}: #{e.message}"
  end
end
puts JSON.generate(out)
"""


def corpus(only):
    for clone in CLONES:
        for path in sorted((WORKSPACE / clone).rglob("*.adoc")):
            if "node_modules" in path.parts or (only and only not in str(path)):
                continue
            yield path


def convert(path, out, attributes=()):
    ruby = out / f"{abs(hash(str(path)))}-rb.pdf"
    rs = out / f"{abs(hash(str(path)))}-rs.pdf"
    subprocess.run(["ruby", "-e", RUBY_CONVERT, str(WORKSPACE), str(path), str(ruby), *attributes],
                   capture_output=True, timeout=300)
    flags = [f for a in attributes for f in ("-a", a)]
    subprocess.run([str(RS), "-a", "reproducible", *flags, "-o", str(rs), str(path)],
                   capture_output=True, timeout=300)
    return path, ruby, rs


# the characters both default text fonts have (Noto Serif and M+ 1mn regular): another one is
# drawn as .notdef by both, which Prawn maps to its character, and krilla to one character
# per font, the others in an /ActualText span that pdf-reader doesn't read
RUBY_COVERAGE = r"""
require 'json'
require 'ttfunk'
sets = ARGV.map {|path| TTFunk::File.open(path).cmap.unicode.first.code_map.select {|_, g| g > 0 }.keys }
puts JSON.generate(sets.reduce(:&))
"""


def coverage():
    fonts = [REPO / "crates/asciidoctor-pdf/data/fonts" / name
             for name in ("notoserif-regular-subset.ttf", "mplus1mn-regular-subset.ttf")]
    r = subprocess.run(["ruby", "-e", RUBY_COVERAGE, *map(str, fonts)], capture_output=True, text=True)
    return {chr(c) for c in json.loads(r.stdout)}


COVERED = None


def norm(text):
    # zero-width spaces (after an ellipsis, an em dash) aren't extracted from Prawn's PDFs;
    # characters a default font lacks are left out (see RUBY_COVERAGE)
    global COVERED
    if COVERED is None:
        COVERED = coverage()
    return "".join(c for c in text.replace("\u200b", "") if c in COVERED and not c.isspace())


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--only", help="only the documents whose path contains this")
    parser.add_argument("--limit", type=int, help="at most this many documents")
    parser.add_argument("-a", "--attribute", action="append", default=[],
                        help="a document attribute for both (NAME=VALUE)")
    parser.add_argument("files", nargs="*", help="documents to compare instead of the corpus")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidoctor-pdf"], cwd=REPO,
                   check=True)
    if args.files:
        paths = [pathlib.Path(f).resolve() for f in args.files]
    else:
        paths = list(corpus(args.only))[: args.limit]
    out = pathlib.Path(tempfile.mkdtemp(prefix="compare-pdf-"))
    with ThreadPoolExecutor(8) as pool:
        converted = list(pool.map(lambda p: convert(p, out, args.attribute), paths))
    pdfs = [str(f) for _, rb, rs in converted for f in (rb, rs) if f.exists()]
    chunks = [pdfs[i::8] for i in range(8)]

    def extract(chunk):
        r = subprocess.run(["ruby", "-e", RUBY_EXTRACT, *chunk], capture_output=True, text=True)
        return json.loads(r.stdout or "{}")

    texts = {}
    with ThreadPoolExecutor(8) as pool:
        for part in pool.map(extract, chunks):
            texts.update(part)
    report = []
    same_pages = same_text = total_pages = same_page_text = 0
    deltas = []
    compared = 0
    for path, rb, rs in converted:
        a, b = texts.get(str(rb)), texts.get(str(rs))
        if not isinstance(a, list) or not isinstance(b, list):
            continue
        compared += 1
        same_pages += len(a) == len(b)
        page_diffs = []
        max_delta = max_x_delta = 0.0
        for k, (pa, pb) in enumerate(zip(a, b)):
            total_pages += 1
            la = [norm(t) for _, t, *_ in pa if norm(t)]
            lb = [norm(t) for _, t, *_ in pb if norm(t)]
            if la == lb:
                same_page_text += 1
                ya = [y for y, t, *_ in pa if norm(t)]
                yb = [y for y, t, *_ in pb if norm(t)]
                page_deltas = [abs(x - y) for x, y in zip(ya, yb)]
                deltas.extend(page_deltas)
                max_delta = max([max_delta, *page_deltas])
                # where the lines start
                xa = [x for _, t, x in pa if norm(t)]
                xb = [x for _, t, x in pb if norm(t)]
                max_x_delta = max([max_x_delta, *(abs(x - y) for x, y in zip(xa, xb))])
            else:
                first = next((i for i, (x, y) in enumerate(zip(la, lb)) if x != y), min(len(la), len(lb)))
                page_diffs.append({"page": k + 1, "ruby": la[first:first + 2], "rs": lb[first:first + 2]})
        doc_same = len(a) == len(b) and not page_diffs
        same_text += doc_same
        # every document, to compare two runs: its pages that differ, and how far apart the
        # lines of the others are at most
        report.append({"path": str(path.relative_to(WORKSPACE) if path.is_relative_to(WORKSPACE) else path), "pages": [len(a), len(b)],
                       "differing_pages": len(page_diffs), "max_line_delta": max_delta,
                       "max_x_delta": round(max_x_delta, 1),
                       "differences": page_diffs[:3]})
    out_dir = REPO / "target/compare-pdf"
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "report.json").write_text(json.dumps(report, indent=1, ensure_ascii=False))
    deltas.sort()
    median = deltas[len(deltas) // 2] if deltas else 0
    p90 = deltas[int(len(deltas) * 0.9)] if deltas else 0
    print(f"{compared} documents: {same_pages} with the same number of pages, "
          f"{same_text} with the same text on every page")
    print(f"{total_pages} pages compared: {same_page_text} with the same lines; "
          f"line positions off by {median:.1f} pt (median), {p90:.1f} pt (90th percentile)")
    same_x = sum(1 for d in report if d["max_x_delta"] <= 0.5)
    print(f"{same_x} documents whose lines all start where Ruby's do (within 0.5 pt)")
    print(f"differences in {(out_dir / 'report.json').relative_to(REPO)}")


if __name__ == "__main__":
    sys.exit(main())
