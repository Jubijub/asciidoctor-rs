#!/usr/bin/env python3
"""Records what every command gives over the corpus, to check that a refactoring changes nothing.

    scripts/snapshot.py before          # build (release), run, write target/snapshot/before.json
    ... refactor ...
    scripts/snapshot.py after before    # the same, then list what differs from `before`

For each .adoc of the sibling clones: the ASG with locations, the HTML, the DocBook, the man
page, the PDF, the EPUB, the formatted source and the linter's report. For each AsciiDoc input of
Asciidoctor's test suite: the ASG, the HTML, the formatted source and the linter's report. A
snapshot holds a hash of the output, the messages and the exit status of each run.
Stricter than the comparisons with Ruby, which only say whether a document still matches.
"""
import hashlib, importlib.util, json, os, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("cmp", REPO / "scripts/compare-with-ruby.py")
cmp = importlib.util.module_from_spec(spec); spec.loader.exec_module(cmp)
BIN = REPO / "target/release"
ENV = {**os.environ, "SOURCE_DATE_EPOCH": "1700000000", "TZ": "UTC"}
SAFE = ["-S", "safe", "-a", "reproducible"]


def run(cmd, cwd, stdin=None):
    try:
        r = subprocess.run(cmd, input=stdin, capture_output=True, cwd=cwd, env=ENV, timeout=120)
        return hashlib.sha256(r.stdout + b"\0" + r.stderr + b"\0%d" % r.returncode).hexdigest()[:16]
    except subprocess.TimeoutExpired:
        return "timeout"


def file_output(cmd, cwd, suffix):
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / ("out" + suffix)
        status = run(cmd + ["-o", str(out)], cwd)
        body = hashlib.sha256(out.read_bytes()).hexdigest()[:16] if out.exists() else "none"
        return status + ":" + body


def asg(contents, cwd):
    request = json.dumps({"contents": contents, "path": "doc.adoc", "type": "block"}).encode()
    return run([str(BIN / "asciidocrs-tck-adapter")], cwd, request)


def document(case):
    label, contents, cwd = case
    path = str(cmp.WORKSPACE / label)
    html = [str(BIN / "asciidocrs"), *SAFE]
    return label, {
        "asg": asg(contents, cwd),
        "html": run(html + ["-o", "-", path], cwd),
        "docbook": run(html + ["-b", "docbook5", "-o", "-", path], cwd),
        "manpage": run(html + ["-b", "manpage", "-o", "-", path], cwd),
        "pdf": file_output([str(BIN / "asciidocrs-pdf"), *SAFE, path], cwd, ".pdf"),
        "epub": file_output([str(BIN / "asciidocrs-epub"), *SAFE, path], cwd, ".epub"),
        "format": run([str(BIN / "asciidocrs-format"), "-"], cwd, contents.encode()),
        "lint": run([str(BIN / "asciidocrs-lint"), path], cwd),
    }


def test_input(case):
    label, contents, cwd = case
    source = contents.encode()
    return "test:" + label, {
        "asg": asg(contents, cwd),
        "html": run([str(BIN / "asciidocrs"), *SAFE, "-o", "-", "-"], cwd, source),
        "format": run([str(BIN / "asciidocrs-format"), "-"], cwd, source),
        "lint": run([str(BIN / "asciidocrs-lint"), "-"], cwd, source),
    }


def main():
    name, *against = sys.argv[1:]
    subprocess.run(["cargo", "build", "-q", "--release", "--workspace"], cwd=REPO, check=True)
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        result = dict(pool.map(document, list(cmp.corpus())))
        result.update(pool.map(test_input, list(cmp.test_inputs())))
    folder = REPO / "target/snapshot"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / f"{name}.json").write_text(json.dumps(result, indent=0, sort_keys=True))
    print(f"{len(result)} documents in target/snapshot/{name}.json")
    for other in against:
        old = json.loads((folder / f"{other}.json").read_text())
        differ = [(label, kind) for label in sorted(old.keys() | result.keys())
                  for kind in sorted(old.get(label, {}).keys() | result.get(label, {}).keys())
                  if old.get(label, {}).get(kind) != result.get(label, {}).get(kind)]
        print(f"{len(differ)} outputs differ from {other}")
        for label, kind in differ[:40]:
            print(f"  {kind}: {label}")
        if differ:
            sys.exit(1)


if __name__ == "__main__":
    main()
