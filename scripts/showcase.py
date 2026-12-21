#!/usr/bin/env python3
"""Renders the snippets of docs/showcase as one HTML page, to see what works and what doesn't.

* docs/showcase/html/*.adoc: the source, then Asciidoctor (Ruby, from ../asciidoctor) and
  asciidoctor-rs side by side, with whether their HTML is the same;
* docs/showcase/format/*.adoc: the source and what asciidocrs-format makes of it;
* docs/showcase/lint/*.adoc: the source and what asciidocrs-lint finds (all rules).

The first line of a snippet may be a comment (`// works: ...`, `// differs: ...`, `// ours
only: ...`) shown as its caption. The page goes to target/showcase/index.html. Builds the
binaries first (release).

    scripts/showcase.py
"""
import html
import pathlib
import re
import subprocess

REPO = pathlib.Path(__file__).resolve().parent.parent
WORKSPACE = REPO.parent
SHOWCASE = REPO / "docs/showcase"
OUT = REPO / "target/showcase"
BIN = REPO / "target/release"
CSS = (REPO / "crates/asciidocrs-html/data/asciidoctor-default.css").read_text()

CHAR_REF = re.compile(r"&#(x[0-9a-fA-F]+|[0-9]+);")


def normalize(text):
    def decode(m):
        body = m.group(1)
        code = int(body[1:], 16) if body.startswith("x") else int(body)
        return m.group(0) if chr(code) in "<>&" else chr(code)
    return CHAR_REF.sub(decode, text).strip()


def run(cmd, path):
    result = subprocess.run(cmd + [str(path)], capture_output=True, text=True, cwd=path.parent)
    return result.stdout, result.stderr


def caption(source):
    lines = source.splitlines()
    notes = []
    while lines and lines[0].startswith("//"):
        notes.append(lines.pop(0)[2:].strip())
    note = " ".join(notes)
    kind = note.split(":", 1)[0] if ":" in note else ""
    css = {"works": "works", "differs": "differs", "differs (edge case)": "differs",
           "differs (Ruby's output is broken)": "ruby-broken", "ours only": "ours"}.get(kind, "info")
    return note, css


def section_html(path):
    source = path.read_text()
    note, css = caption(source)
    ruby, ruby_err = run(["ruby", "-I", str(WORKSPACE / "asciidoctor/lib"),
                          str(WORKSPACE / "asciidoctor/bin/asciidoctor"), "-s", "-a",
                          "reproducible", "-o", "-"], path)
    ours, ours_err = run([str(BIN / "asciidoctor-rs"), "-s", "-a", "reproducible", "-o", "-"], path)
    same = normalize(ruby) == normalize(ours)
    verdict = ("<span class='same'>same HTML</span>" if same
               else "<span class='diff'>different HTML</span>")
    messages = ""
    for name, err in (("Ruby", ruby_err), ("asciidoctor-rs", ours_err)):
        if err.strip():
            messages += f"<pre class='msg'>{name}: {html.escape(err.strip())}</pre>"
    return f"""
<section class="snippet {css}">
<h3>{html.escape(path.name)} {verdict}</h3>
<p class="note">{html.escape(note)}</p>
<pre class="src">{html.escape(source)}</pre>
<div class="cols">
<div class="col"><div class="label">Asciidoctor (Ruby)</div><div class="render">{ruby}</div></div>
<div class="col"><div class="label">asciidoctor-rs</div><div class="render">{ours}</div></div>
</div>{messages}
</section>"""


def format_html(path):
    source = path.read_text()
    note, css = caption(source)
    result = subprocess.run([str(BIN / "asciidocrs-format"), "-"], input=source,
                            capture_output=True, text=True)
    changed = result.stdout != source
    verdict = ("<span class='diff'>reformatted</span>" if changed
               else "<span class='same'>unchanged</span>")
    return f"""
<section class="snippet {css}">
<h3>{html.escape(path.name)} {verdict}</h3>
<p class="note">{html.escape(note)}</p>
<div class="cols">
<div class="col"><div class="label">before</div><pre class="src">{html.escape(source)}</pre></div>
<div class="col"><div class="label">after asciidocrs-format</div><pre class="src">{html.escape(result.stdout)}</pre></div>
</div>
</section>"""


def lint_html(path):
    source = path.read_text()
    result = subprocess.run([str(BIN / "asciidocrs-lint"), "--select", "ALL", "-"], input=source,
                            capture_output=True, text=True)
    return f"""
<section class="snippet info">
<h3>{html.escape(path.name)}</h3>
<div class="cols">
<div class="col"><div class="label">source</div><pre class="src">{html.escape(source)}</pre></div>
<div class="col"><div class="label">asciidocrs-lint --select ALL</div><pre class="src">{html.escape(result.stdout)}</pre></div>
</div>
</section>"""


def main():
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-html",
                    "-p", "asciidocrs-format", "-p", "asciidocrs-lint"], cwd=REPO, check=True)
    parts = ["<h2>HTML: Asciidoctor (Ruby) and asciidoctor-rs</h2>"]
    parts += [section_html(p) for p in sorted((SHOWCASE / "html").glob("*.adoc"))]
    parts.append("<h2>Formatter</h2>")
    parts += [format_html(p) for p in sorted((SHOWCASE / "format").glob("*.adoc"))]
    parts.append("<h2>Linter</h2>")
    parts += [lint_html(p) for p in sorted((SHOWCASE / "lint").glob("*.adoc"))]
    page = f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8"><title>asciidoctor-rs showcase</title>
<style>{CSS}</style>
<style>
body {{ max-width: none; padding: 1em 2em; }}
section.snippet {{ border-left: 6px solid #ccc; padding: .5em 1em; margin: 1.5em 0; background: #fafafa; }}
section.works {{ border-color: #3c9a3c; }} section.differs {{ border-color: #d08c00; }}
section.ruby-broken {{ border-color: #2156a5; }} section.ours {{ border-color: #7a3cb4; }}
.note {{ font-style: italic; }} .same {{ color: #3c9a3c; font-size: .7em; }} .diff {{ color: #c33; font-size: .7em; }}
pre.src {{ background: #fff; border: 1px solid #ddd; padding: .5em; font-size: .85em; white-space: pre-wrap; }}
pre.msg {{ color: #a00; font-size: .8em; }}
.cols {{ display: flex; gap: 1.5em; }} .col {{ flex: 1; min-width: 0; }}
.label {{ font-weight: bold; color: #555; margin-bottom: .3em; }}
.render {{ background: #fff; border: 1px solid #ddd; padding: .75em; }}
</style></head><body>
<h1>asciidoctor-rs showcase</h1>
<p>Border colours: green works, orange differs, blue differs where Ruby's output is broken,
purple asciidoctor-rs only. Generated by <code>scripts/showcase.py</code> from
<code>docs/showcase</code>.</p>
{''.join(parts)}
</body></html>"""
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "index.html").write_text(page)
    print(OUT / "index.html")


if __name__ == "__main__":
    main()
