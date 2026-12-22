#!/usr/bin/env python3
"""Renders the snippets of docs/showcase as one HTML page, to see what works and what doesn't.

* docs/showcase/html/*.adoc: the source, then Asciidoctor (Ruby, from ../asciidoctor) and
  asciidoctor-rs side by side, with whether their HTML is the same;
* docs/showcase/man/*.adoc: the source, then the man pages of both (`-b manpage`), shown
  through mandoc, with whether their roff is the same;
* docs/showcase/pdf/*.adoc: the source, then the PDFs of asciidoctor-pdf (Ruby, from
  ../asciidoctor-pdf) and asciidocrs-pdf side by side, with whether their text lines are the
  same and at the same places (as scripts/compare-pdf-with-ruby.py compares them);
* docs/showcase/format/*.adoc: the source and what asciidocrs-format makes of it;
* docs/showcase/lint/*.adoc: the source and what asciidocrs-lint finds (all rules).

The first line of a snippet may be a comment (`// works: ...`, `// differs: ...`, `// ours
only: ...`) shown as its caption. The page goes to target/showcase/index.html. Builds the
binaries first (release).

    scripts/showcase.py

With `--differences`, only the HTML and PDF snippets that differ, in one file that needs no
other (target/showcase/differences.html): the source, both renderings, and the lines of HTML
that differ. The PDFs are pictures, drawn by scripts/pdf-to-png.swift (macOS).
"""
import base64
import difflib
import html
import importlib.util
import json
import pathlib
import re
import subprocess
import sys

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
    ours, ours_err = run([str(BIN / "asciidocrs"), "-s", "-a", "reproducible", "-o", "-"], path)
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


RUBY_ASCIIDOCTOR = ["ruby", "-I", str(WORKSPACE / "asciidoctor/lib"),
                    str(WORKSPACE / "asciidoctor/bin/asciidoctor")]


def mandoc(roff):
    result = subprocess.run(["mandoc", "-T", "html", "-O", "fragment"], input=roff,
                            capture_output=True, text=True)
    return result.stdout if result.returncode == 0 else f"<pre>{html.escape(roff)}</pre>"


def man_html(path):
    source = path.read_text()
    note, css = caption(source)
    ruby, ruby_err = run(RUBY_ASCIIDOCTOR + ["-b", "manpage", "-a", "reproducible", "-o", "-"], path)
    ours, ours_err = run([str(BIN / "asciidocrs"), "-b", "manpage", "-a", "reproducible", "-o", "-"],
                         path)
    verdict = ("<span class='same'>same roff</span>" if ruby == ours
               else "<span class='diff'>different roff</span>")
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
<div class="col"><div class="label">Asciidoctor (Ruby), through mandoc</div><div class="render man">{mandoc(ruby)}</div></div>
<div class="col"><div class="label">asciidoctor-rs, through mandoc</div><div class="render man">{mandoc(ours)}</div></div>
</div>{messages}
</section>"""


def compare_pdf_module():
    spec = importlib.util.spec_from_file_location("compare_pdf", REPO / "scripts/compare-pdf-with-ruby.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def pdf_html(path, cmp):
    source = path.read_text()
    note, css = caption(source)
    out = OUT / "pdf"
    out.mkdir(parents=True, exist_ok=True)
    _, ruby, ours = cmp.convert(path, out)
    ruby = ruby.rename(out / f"{path.stem}-ruby.pdf") if ruby.exists() else None
    ours = ours.rename(out / f"{path.stem}-rs.pdf") if ours.exists() else None
    lines = {}
    if ruby and ours:
        r = subprocess.run(["ruby", "-e", cmp.RUBY_EXTRACT, str(ruby), str(ours)],
                           capture_output=True, text=True)
        lines = json.loads(r.stdout or "{}")
    a, b = lines.get(str(ruby)), lines.get(str(ours))
    if isinstance(a, list) and isinstance(b, list):
        def page_lines(pages):
            return [[(cmp.norm(t), y, x, e) for y, t, x, e in page if cmp.norm(t)] for page in pages]
        pa, pb = page_lines(a), page_lines(b)
        same_text = [[t for t, *_ in p] for p in pa] == [[t for t, *_ in p] for p in pb]
        offset = max((abs(u - v) for p, q in zip(pa, pb) for la, lb in zip(p, q)
                      for u, v in zip(la[1:], lb[1:])), default=0.0)
        if same_text and offset <= 0.5:
            verdict = "<span class='same'>same lines at the same places</span>"
        elif same_text:
            verdict = f"<span class='diff'>same lines, up to {offset:.1f} pt apart</span>"
        else:
            verdict = "<span class='diff'>different lines</span>"
    else:
        verdict = "<span class='diff'>not converted by both</span>"

    def view(pdf):
        if not pdf:
            return "<p>(no PDF)</p>"
        rel = pdf.relative_to(OUT)
        return (f"<object class='pdf' data='{rel}#view=FitH' type='application/pdf'>"
                f"<a href='{rel}'>{rel.name}</a></object>")
    return f"""
<section class="snippet {css}">
<h3>{html.escape(path.name)} {verdict}</h3>
<p class="note">{html.escape(note)}</p>
<pre class="src">{html.escape(source)}</pre>
<div class="cols">
<div class="col"><div class="label">asciidoctor-pdf (Ruby)</div>{view(ruby)}</div>
<div class="col"><div class="label">asciidocrs-pdf</div>{view(ours)}</div>
</div>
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


def source_of(path):
    """The snippet without its caption."""
    lines = path.read_text().splitlines()
    while lines and lines[0].startswith("//"):
        lines.pop(0)
    return "\n".join(lines).strip()


DIFFERENCES_CSS = """
:root { --page: #f4f5f7; --card: #fff; --ink: #1d232b; --soft: #5b6673; --line: #d9dee5;
  --ruby: #b3263a; --ours: #1f6f54; }
@media (prefers-color-scheme: dark) { :root:not([data-theme=light]) { --page: #14171b;
  --card: #1d2127; --ink: #e4e8ee; --soft: #9aa5b2; --line: #333a43; --ruby: #f08a98; --ours: #6fcfab; } }
:root[data-theme=dark] { --page: #14171b; --card: #1d2127; --ink: #e4e8ee; --soft: #9aa5b2;
  --line: #333a43; --ruby: #f08a98; --ours: #6fcfab; }
* { box-sizing: border-box; }
body { margin: 0; padding: 2rem clamp(1rem, 4vw, 3rem) 4rem; background: var(--page);
  color: var(--ink); font: 1rem/1.55 system-ui, sans-serif; }
main { max-width: 76rem; margin: auto; }
h1 { font-size: 1.7rem; line-height: 1.2; margin: 0 0 .5rem; text-wrap: balance; }
h2 { font-size: 1.25rem; margin: 3rem 0 1rem; }
h3 { font-size: 1.05rem; margin: 0 0 .25rem; }
p { max-width: 70ch; margin: .4rem 0; } .soft { color: var(--soft); }
article { background: var(--card); border: 1px solid var(--line); border-radius: 6px;
  padding: 1.1rem 1.25rem 1.25rem; margin: 1rem 0; }
pre { font: .82rem/1.5 ui-monospace, Menlo, Consolas, monospace; white-space: pre-wrap;
  overflow-wrap: anywhere; margin: .75rem 0; padding: .7rem .85rem; border: 1px solid var(--line);
  border-radius: 4px; }
.cols { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 24rem), 1fr));
  gap: 1rem; } .cols > div { min-width: 0; }
.who { font-size: .85rem; font-weight: 600; margin-bottom: .3rem; }
.who.ruby { color: var(--ruby); } .who.ours { color: var(--ours); }
iframe, .pages { width: 100%; border: 1px solid var(--line); border-radius: 4px; background: #fff; }
.pages img { display: block; width: 100%; } .pages img + img { border-top: 3px double #999; }
iframe { display: block; } del, ins { display: block; text-decoration: none; }
del { color: var(--ruby); } ins { color: var(--ours); }
summary { cursor: pointer; color: var(--soft); font-size: .9rem; margin-top: .75rem; }
ul { padding-left: 1.2rem; max-width: 70ch; }
"""


def article(path, ruby, ours, more=""):
    note, _ = caption(path.read_text())
    kind, _, text = note.partition(": ")
    title = path.stem.split("-", 1)[1].replace("-", " ").capitalize()
    text = text[:1].upper() + text[1:]
    kind = re.sub(r"^differs( \((.*)\))?$", lambda m: m[2] or "", kind)
    kind = f" <span class='soft'>({html.escape(kind)})</span>" if kind else ""
    return f"""
<article>
<h3>{html.escape(title)}{kind}</h3>
<p>{html.escape(text)}</p>
<pre>{html.escape(source_of(path))}</pre>
<div class="cols">
<div><div class="who ruby">Ruby</div>{ruby}</div>
<div><div class="who ours">asciidoctor-rs</div>{ours}</div>
</div>{more}
</article>"""


def differences():
    """The page of what differs, HTML then PDF."""
    parts = []
    for path in sorted((SHOWCASE / "html").glob("*.adoc")):
        if not caption(path.read_text())[0].startswith("differs"):
            continue
        ruby, _ = run(RUBY_ASCIIDOCTOR + ["-s", "-a", "reproducible", "-o", "-"], path)
        ours, _ = run([str(BIN / "asciidocrs"), "-s", "-a", "reproducible", "-o", "-"], path)
        if normalize(ruby) == normalize(ours):
            print(f"{path.name}: the same HTML, though its caption says it differs", file=sys.stderr)
        lines = [l for l in difflib.unified_diff(normalize(ruby).splitlines(),
                                                 normalize(ours).splitlines(), n=0, lineterm="")
                 if not l.startswith(("---", "+++", "@@"))]
        diff = "".join(f"<{t}>{html.escape(l)}</{t}>" for l in lines
                       for t in ("del" if l[0] == "-" else "ins",))

        def frame(body):
            page = (f"<!DOCTYPE html><meta charset=utf-8><style>{CSS}</style>"
                    f"<style>body{{margin:0;padding:.75rem 1rem}}</style><body>{body}")
            height = 5 + 1.7 * (body.count("<br>") + body.count("\n<p>") + len(body) // 220)
            return (f"<iframe sandbox title='rendering' style='height:{height:.0f}rem' "
                    f"srcdoc=\"{html.escape(page)}\"></iframe>")
        parts.append(article(path, frame(ruby), frame(ours),
                             f"<details open><summary>HTML that differs</summary><pre>{diff}</pre></details>"))
    pdfs = []
    cmp = compare_pdf_module()
    out = OUT / "pdf"
    snippets = [p for p in sorted((SHOWCASE / "pdf").glob("*.adoc"))
                if caption(p.read_text())[0].startswith("differs")]
    for old in out.glob("*.png"):
        old.unlink()
    for path in snippets:
        pdf_html(path, cmp)
    files = [str(out / f"{p.stem}-{who}.pdf") for p in snippets for who in ("ruby", "rs")]
    subprocess.run(["swift", str(REPO / "scripts/pdf-to-png.swift"), "2", "2", *files],
                   check=True, stdin=subprocess.DEVNULL)
    for path in snippets:
        def pages(who):
            images = [base64.b64encode(p.read_bytes()).decode()
                      for p in sorted(out.glob(f"{path.stem}-{who}-?.png"))]
            return "<div class='pages'>" + "".join(
                f"<img alt='page {k + 1}' src='data:image/png;base64,{i}'>"
                for k, i in enumerate(images)) + "</div>"
        pdfs.append(article(path, pages("ruby"), pages("rs")))
    page = f"""<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Ruby and asciidoctor-rs: what still differs</title>
<meta name="claude:search" content="Side-by-side comparison of AsciiDoc rendered by Asciidoctor (Ruby) and by asciidoctor-rs: for each known difference in HTML and PDF, the source, both renderings, and the lines of HTML that differ. A visual diff, or regression gallery.">
<style>{DIFFERENCES_CSS}</style></head><body><main>
<h1>Ruby and asciidoctor-rs: what still differs</h1>
<p>Each known difference in HTML and PDF: the source, how Asciidoctor (Ruby) renders it, how
asciidoctor-rs does. PDF pages are cut below their content.</p>
<h2>HTML ({len(parts)})</h2>{"".join(parts)}
<h2>PDF ({len(pdfs)})</h2>{"".join(pdfs)}
<h2>Known, not shown</h2>
<ul>
<li>PDF: remote images (<code>allow-uri-read</code>), orphans and widows, and PDF/A aren't done.</li>
<li>PDF: list markers are 0.5 pt closer together in Ruby (character spacing), too little to see.</li>
<li>HTML: an <code>htmlsyntax</code> entry that Ruby resets at a <code>backend</code> entry
(<code>&lt;hr&gt;</code> or <code>&lt;hr/&gt;</code>), which looks the same; includes in encodings
other than UTF-8 and ISO-8859-1.</li>
</ul>
</main></body></html>"""
    (OUT / "differences.html").write_text(page)
    print(OUT / "differences.html")


def main():
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-html",
                    "-p", "asciidocrs-pdf", "-p", "asciidocrs-format", "-p", "asciidocrs-lint"], cwd=REPO, check=True)
    OUT.mkdir(parents=True, exist_ok=True)
    if "--differences" in sys.argv[1:]:
        return differences()
    parts = ["<h2>HTML: Asciidoctor (Ruby) and asciidoctor-rs</h2>"]
    parts += [section_html(p) for p in sorted((SHOWCASE / "html").glob("*.adoc"))]
    parts.append("<h2>Man pages: Asciidoctor (Ruby) and asciidoctor-rs</h2>")
    parts += [man_html(p) for p in sorted((SHOWCASE / "man").glob("*.adoc"))]
    parts.append("<h2>PDF: asciidoctor-pdf (Ruby) and asciidocrs-pdf</h2>")
    cmp = compare_pdf_module()
    parts += [pdf_html(p, cmp) for p in sorted((SHOWCASE / "pdf").glob("*.adoc"))]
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
object.pdf {{ width: 100%; height: 60em; border: 1px solid #ddd; }}
.render.man h1, .render.man h2 {{ font-size: 1.1em; }}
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
