#!/usr/bin/env python3
"""Compares the PDF themes asciidoctor-rs loads with asciidoctor-pdf (Ruby)'s ThemeLoader.

Loads each bundled theme and each theme of asciidoctor-pdf's test fixtures with both, and
compares the keys and values (numbers compared as numbers, font paths from the bundled fonts
directory written GEM_FONTS_DIR/...). Prawn isn't needed: the theme loader only needs
Asciidoctor.

    scripts/compare-pdf-themes-with-ruby.py
"""
import json
import pathlib
import subprocess
import sys

REPO = pathlib.Path(__file__).resolve().parent.parent
PDF = REPO.parent / "asciidoctor-pdf"

RUBY = r"""
require 'json'
require 'set'
require 'yaml'
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'lib')
$LOAD_PATH.unshift File.join(ARGV[1], 'lib')
require 'asciidoctor'
require 'asciidoctor/pdf/theme_loader'
Asciidoctor::LoggerManager.logger = Logger.new(nil)
fonts = Asciidoctor::PDF::ThemeLoader::FontsDir
conv = lambda do |v|
  case v
  when Hash then v.to_h {|k, x| [k.to_s, conv.(x)] }
  when Array then v.map {|x| conv.(x) }
  when String then v.start_with?(fonts) ? 'GEM_FONTS_DIR' + v[fonts.length..] : v.to_s
  when Symbol then v.to_s
  else v
  end
end
out = {}
JSON.parse($stdin.read).each do |arg|
  begin
    t = arg.end_with?('.yml') ? Asciidoctor::PDF::ThemeLoader.load_theme(File.basename(arg), File.dirname(arg)) : Asciidoctor::PDF::ThemeLoader.load_theme(arg)
    h = t.to_h.reject {|k, _| k == :__dir__ }
    out[arg] = h.to_h {|k, v| [k.to_s, conv.(v)] }
  rescue Exception => e
    out[arg] = "ERROR: #{e.class}: #{e.message}"
  end
end
puts JSON.generate(out)
"""


def same(a, b):
    if isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        return abs(a - b) < 1e-9
    if isinstance(a, list) and isinstance(b, list):
        return len(a) == len(b) and all(same(x, y) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict):
        return a.keys() == b.keys() and all(same(a[k], b[k]) for k in a)
    return a == b


def main():
    subprocess.run(["cargo", "build", "-q", "-p", "asciidoctor-pdf", "--example", "dump_theme"],
                   cwd=REPO, check=True)
    names = [p.name[:-10] for p in sorted((PDF / "data/themes").glob("*-theme.yml"))]
    files = [str(p) for p in sorted((PDF / "spec/fixtures").glob("*theme*.yml"))]
    cases = names + files
    rb = json.loads(subprocess.run(
        ["ruby", "-e", RUBY, str(REPO.parent / "asciidoctor"), str(PDF)],
        input=json.dumps(cases), capture_output=True, text=True, check=True).stdout)
    failures = 0
    for case in cases:
        r = subprocess.run([str(REPO / "target/debug/examples/dump_theme"), case],
                           capture_output=True, text=True)
        ours = json.loads(r.stdout) if r.returncode == 0 else f"ERROR: {r.stderr.strip()}"
        theirs = rb.get(case)
        if isinstance(theirs, str) or isinstance(ours, str):
            if not (isinstance(theirs, str) and isinstance(ours, str)):
                failures += 1
                print(f"{pathlib.Path(case).name}: ruby {str(theirs)[:100]} | rs {str(ours)[:100]}")
            continue
        diffs = [k for k in sorted(set(theirs) | set(ours))
                 if not same(theirs.get(k), ours.get(k))]
        if diffs:
            failures += 1
            print(f"{pathlib.Path(case).name}: {len(diffs)} keys differ")
            for k in diffs[:5]:
                print(f"   {k}: ruby {theirs.get(k)!r} | rs {ours.get(k)!r}")
    print(f"{len(cases) - failures} of {len(cases)} themes identical")


if __name__ == "__main__":
    sys.exit(main())
