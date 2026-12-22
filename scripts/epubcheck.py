#!/usr/bin/env python3
"""Converts documents to EPUB with asciidocrs-epub and checks them with EPUBCheck.

    scripts/epubcheck.py [FILE...]

Without files: this project's documents and showcase, and the fixtures of asciidoctor-epub3.
Needs `epubcheck` (`brew install epubcheck`). The publications and reports go to
target/epubcheck/.
"""
import collections
import json
import pathlib
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

REPO = pathlib.Path(__file__).resolve().parent.parent
OUT = REPO / "target/epubcheck"


def check(job):
    number, file = job
    epub, report = OUT / f"{number}.epub", OUT / f"{number}.json"
    epub.unlink(missing_ok=True)
    report.unlink(missing_ok=True)
    run = subprocess.run([REPO / "target/release/asciidocrs-epub", "-o", epub, file],
                         capture_output=True, text=True)
    if run.returncode:
        return file, None, run.stderr.strip()
    subprocess.run(["epubcheck", epub, "-q", "--json", report], capture_output=True)
    messages = json.loads(report.read_text())["messages"]
    return file, [m for m in messages if m["severity"] in ("FATAL", "ERROR", "WARNING")], ""


def main():
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "asciidocrs-epub"], cwd=REPO,
                   check=True)
    OUT.mkdir(parents=True, exist_ok=True)
    files = [pathlib.Path(f).resolve() for f in sys.argv[1:]] or sorted(
        [*REPO.glob("docs/*.adoc"), *REPO.glob("docs/showcase/html/*.adoc"),
         *REPO.glob("docs/showcase/pdf/*.adoc"),
         *(REPO.parent / "asciidoctor-epub3/spec/fixtures").rglob("*.adoc")])
    totals, wrong = collections.Counter(), 0
    with ThreadPoolExecutor(6) as pool:
        for file, messages, error in pool.map(check, enumerate(files)):
            if messages is None:
                print(f"{file}: not converted: {error}")
            elif messages:
                wrong += 1
                print(file)
                for m in messages:
                    totals[m["ID"]] += 1
                    where = m["locations"][0] if m["locations"] else {"path": "", "line": 0}
                    print(f"    {m['ID']} {where['path']}:{where['line']} {m['message'][:150]}")
    print(f"{len(files) - wrong} of {len(files)} without a problem; {dict(totals)}")


if __name__ == "__main__":
    main()
