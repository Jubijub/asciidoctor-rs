#!/usr/bin/env python3
"""Compares the EPUB publications of asciidocrs-epub with asciidoctor-epub3 (Ruby)'s.

Both convert the .adoc files of the sibling clones (partials aside), in a temporary directory,
and each XHTML document, nav.xhtml, toc.xhtml and toc.ncx is compared, then the list of files,
the metadata, the media types and the reading order of the package document.

    scripts/compare-epub-with-ruby.py
    scripts/compare-epub-with-ruby.py --only asciidoctor-epub3   # paths containing this
    scripts/compare-epub-with-ruby.py --tests      # the AsciiDoc inputs of Asciidoctor's tests
    scripts/compare-epub-with-ruby.py doc.adoc     # these files

Needs the gems gepub, mime-types and sass. Before comparing, both sides are made the same where
they differ on purpose or in writing only (docs/design.adoc, "Against Asciidoctor (Ruby)", and docs/internals.adoc, "EPUB 3"): see `normalize`.
Differences go to target/compare-epub/<set>.json, each with the first differing line.
"""
import argparse
import hashlib
import html
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
RS = REPO / "target/release/asciidocrs-epub"
CLONES = ["asciidoc-lang", "asciidoc-tck", "asciidoctor", "asciidoctor-epub3", "asciidoctor-pdf",
          "asciidoctor.js", "asciidoctor.org"]

# reads [label, path or null, contents, directory, output] cases
RUBY = r"""
require 'json'
require 'logger'
$LOAD_PATH.unshift File.join(ARGV[0], 'asciidoctor/lib'), File.join(ARGV[0], 'asciidoctor-epub3/lib')
require 'asciidoctor'
require 'asciidoctor-epub3'
out = {}
JSON.parse($stdin.read).each do |label, path, contents, dir, to|
  begin
    Asciidoctor::LoggerManager.logger = Logger.new(nil)
    options = { safe: :unsafe, to_file: false, standalone: true, backend: 'epub3', base_dir: dir,
      attributes: { 'reproducible' => '', 'outdir' => dir, 'ebook-validate' => nil, 'ebook-extract' => nil } }
    # `safe` writes nothing outside of the document's directory: the book is written here
    book = path ? Asciidoctor.convert_file(path, options) : Asciidoctor.convert(contents, options)
    book.generate_epub to
    out[label] = nil
  rescue Exception => e
    out[label] = "#{e.class}: #{e.message}"
  end
end
$stderr.flush
File.write ARGV[1], JSON.generate(out)
"""

CHAR_REF = re.compile(r"&#(x[0-9a-fA-F]+|[0-9]+);")


def normalize(text):
    """Takes out what differs on purpose, or is a mistake of asciidoctor-epub3."""
    def decode(m):
        body = m.group(1)
        code = int(body[1:], 16) if body.startswith("x") else int(body)
        return m.group(0) if chr(code) in "<>&" else chr(code)
    text = text.lstrip("\ufeff").replace("\r\n", "\n")
    # the title of a section is escaped twice in its `title` attribute
    text = re.sub(r'(<section [^>]*?title=)("[^"]*")',
                  lambda m: m.group(1) + re.sub(r"&amp;(#?\w+;)", r"&\1", m.group(2)), text)
    # the title of a page can't have elements
    text = re.sub(r"<title>(.*?)</title>",
                  lambda m: "<title>" + re.sub(r"<[^>]*>", "", m.group(1)) + "</title>", text)
    text = CHAR_REF.sub(decode, text)
    # a rule for each use of an icon
    text = re.sub(r"(<style>\n)((?:\.i-.*\n)+)", lambda m: m.group(1) + "".join(
        sorted(set(m.group(2).splitlines(True)))), text)
    # counts the sections with subsections, not the levels
    text = re.sub(r'(<meta name="dtb:depth" content=)"\d+"', r"\1", text)
    # landmarks Ruby means to write (`item.style`, which sections don't have)
    text = re.sub(r'<li><a epub:type="(?:appendix|bibliography|glossary|index|preface)".*\n', "", text)
    # an address outside of the publication (`../a.png`) is in `media/` in ours
    text = re.sub(r'(src=")((?:\.\./)+|media/)', r"\1", text)
    return "\n".join(line.rstrip() for line in text.split("\n") if line.strip())


def package(xml):
    """What the package document says, without ids nor the order of attributes."""
    ns = {"o": "http://www.idpf.org/2007/opf"}
    root = ET.fromstring(xml)
    lines = []
    for e in root.find("o:metadata", ns):
        tag = e.tag.split("}")[1]
        attributes = {k: v for k, v in e.attrib.items() if k in ("property", "name", "content")}
        if attributes.get("name") == "cover":
            continue  # the last image added, a back cover included, for gepub
        lines.append(f"{tag} {sorted(attributes.items())} {html.unescape((e.text or '').strip())}")
    lines.sort()
    hrefs = {}
    items = []
    for e in root.find("o:manifest", ns):
        hrefs[e.get("id")] = e.get("href")
        # `scripted`, `mathml` and `remote-resources` are ours alone
        properties = [p for p in (e.get("properties") or "").split()
                      if p not in ("scripted", "mathml", "remote-resources")]
        href = re.sub(r"^((\.\./)+|media/)", "", html.unescape(e.get("href")))
        items.append(f"item {href} {e.get('media-type')} {properties}")
    lines += sorted(items)
    lines += [f"itemref {hrefs.get(e.get('idref'))} {e.get('linear')}" for e in root.find("o:spine", ns)]
    return "\n".join(lines)


def contents(path):
    files = {}
    with zipfile.ZipFile(path) as z:
        files["(files)"] = "\n".join(sorted(
            re.sub(r"^EPUB/((\.\./)+|media/)", "EPUB/", n) for n in z.namelist()))
        for name in z.namelist():
            if name.endswith((".xhtml", ".ncx")):
                files[name] = normalize(z.read(name).decode("utf-8", "replace"))
            elif name.endswith(".opf"):
                files[name] = package(z.read(name))
    return files


def corpus(only):
    for clone in CLONES:
        for path in sorted((WORKSPACE / clone).rglob("*")):
            if path.suffix not in (".adoc", ".asciidoc", ".asc") or "node_modules" in path.parts:
                continue
            if only and only not in str(path):
                continue
            try:
                path.read_text()
                yield path
            except (UnicodeDecodeError, OSError):
                pass


def first_difference(a, b):
    la, lb = a.split("\n"), b.split("\n")
    for k, (x, y) in enumerate(zip(la, lb)):
        if x != y:
            return k + 1, x, y
    k = min(len(la), len(lb))
    return k + 1, "\n".join(la[k:k + 3]), "\n".join(lb[k:k + 3])


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--only", help="only the cases whose name contains this")
    parser.add_argument("--tests", action="store_true")
    parser.add_argument("paths", nargs="*")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-epub"], cwd=REPO, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = pathlib.Path(tmp)
        cases = []

        def case(label, path, text, directory):
            key = hashlib.sha1(label.encode()).hexdigest()[:16]
            cases.append((label, path, text, directory, str(tmp / f"{key}.rb.epub"), str(tmp / f"{key}.rs.epub")))

        if args.tests:
            extracted = subprocess.run(["ruby", str(REPO / "scripts/extract-ruby-test-inputs.rb")],
                                       capture_output=True, text=True, check=True).stdout
            for i in json.loads(extracted):
                label = f"{i['file']}:{i['line']}"
                if not args.only or args.only in label:
                    case(label, None, i["contents"], str(WORKSPACE / "asciidoctor/test"))
        else:
            for p in [pathlib.Path(p).resolve() for p in args.paths] or corpus(args.only):
                label = str(p.relative_to(WORKSPACE)) if p.is_relative_to(WORKSPACE) else str(p)
                case(label, str(p), None, str(p.parent))

        def ruby(n):
            answer = tmp / f"ruby{n}.json"
            subprocess.run(["ruby", "-W0", "-e", RUBY, str(WORKSPACE), str(answer)], cwd=tmp,
                           input=json.dumps([c[:5] for c in cases[n::8]]), capture_output=True, text=True)
            return json.loads(answer.read_text()) if answer.exists() else {}

        def rust(c):
            label, path, text, directory, _, to = c
            command = [str(RS), "-S", "unsafe", "-B", directory, "-a", "reproducible",
                       "-a", "ebook-validate!", "-a", "ebook-extract!", "-o", to, path or "-"]
            try:
                done = subprocess.run(command, input=text or "", capture_output=True, text=True, timeout=120)
                return None if done.returncode == 0 else done.stderr.strip()
            except subprocess.TimeoutExpired:
                return "timeout"

        errors = {}
        with ThreadPoolExecutor(8) as pool:
            for part in pool.map(ruby, range(8)):
                errors.update(part)
            ours = list(pool.map(rust, cases))

        math = 0
        diffs, failed, same, kinds = [], [], 0, Counter()
        for c, error in zip(cases, ours):
            label = c[0]
            theirs = errors.get(label, "missing")
            if theirs or not os.path.exists(c[4]):
                failed.append({"case": label, "ruby": theirs, "rs": error})
                continue
            if error:
                diffs.append({"case": label, "file": "", "line": 0, "ruby": "", "rs": f"ERROR: {error}"})
                continue
            a, b = contents(c[4]), contents(c[5])
            if any("[#<Asciidoctor::" in text for text in a.values()):
                failed.append({"case": label, "ruby": "writes its objects (a list in a preamble)", "rs": None})
                continue
            if any("<math " in text for text in b.values()):
                math += 1  # AsciiMath needs the gem asciimath with Ruby
                continue
            found = []
            for name in sorted(a.keys() | b.keys()):
                x, y = a.get(name), b.get(name)
                if x != y and x is not None and y is not None:
                    line, rb, rs = first_difference(x, y)
                    found.append({"case": label, "file": name, "line": line, "ruby": rb, "rs": rs})
                    kinds[name if name.startswith("(") or name.endswith((".opf", ".ncx", "nav.xhtml", "toc.xhtml")) else "chapters"] += 1
            diffs += found
            same += not found
    out_dir = REPO / "target/compare-epub"
    out_dir.mkdir(parents=True, exist_ok=True)
    out = out_dir / f"{'tests' if args.tests else 'corpus'}.json"
    out.write_text(json.dumps({"differences": diffs, "ruby_failed": failed}, indent=1, ensure_ascii=False))
    print(f"{same} of {len(cases) - len(failed) - math} identical (differences in {out.relative_to(REPO)})")
    if kinds:
        print("differing files:", ", ".join(f"{k} {n}" for k, n in kinds.most_common()))
    if failed or math:
        print(f"left out: {len(failed)} Ruby fails on, {math} with AsciiMath")


if __name__ == "__main__":
    sys.exit(main())
