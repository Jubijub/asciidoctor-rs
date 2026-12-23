#!/usr/bin/env python3
"""Times asciidoctor-rs next to Asciidoctor (Ruby) and Asciidoctor.js, from the sibling clones.

Each case is timed twice, the best of RUNS runs (after one that doesn't count):
- cold: the command run once on the document, as from a shell: starting the program (and, for
  Ruby and Node.js, loading the converter) is part of it;
- warm: what one more conversion costs in a process that has already done ten (the same document
  given 30 times, less the time for 10 times, over 20): what a long-running process pays, with
  the code loaded and compiled by the just-in-time compilers.
The peak memory is that of the cold run.

    scripts/benchmark.py [--runs N] [--no-pdf] [--no-epub]

Ruby is run without and with its compiler (`--yjit`). Nothing highlights code.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CLONES = ROOT.parent
TARGET = ROOT / "target" / "release"
RUBY = ["ruby", "-W0", "-I", str(CLONES / "asciidoctor/lib")]
RUBY_PDF = ["-I", str(CLONES / "asciidoctor-pdf/lib"), str(CLONES / "asciidoctor-pdf/bin/asciidoctor-pdf")]
RUBY_EPUB = [
    *["-I", str(CLONES / "asciidoctor-epub3/lib")],
    str(CLONES / "asciidoctor-epub3/bin/asciidoctor-epub3"),
]
HTML = {
    "asciidoctor-rs": [str(TARGET / "asciidocrs")],
    "Ruby": [*RUBY, str(CLONES / "asciidoctor/bin/asciidoctor")],
    "Ruby, YJIT": [*RUBY, "--yjit", str(CLONES / "asciidoctor/bin/asciidoctor")],
    "Asciidoctor.js": ["node", "asciidoctor.mjs"],
}
PDF = {
    "asciidoctor-rs": [str(TARGET / "asciidocrs-pdf")],
    "Ruby": [*RUBY, *RUBY_PDF],
    "Ruby, YJIT": [*RUBY, "--yjit", *RUBY_PDF],
}
EPUB = {
    "asciidoctor-rs": [str(TARGET / "asciidocrs-epub")],
    "Ruby": [*RUBY, *RUBY_EPUB],
    "Ruby, YJIT": [*RUBY, "--yjit", *RUBY_EPUB],
}
# what the command of Asciidoctor.js does for each file (the command itself needs `npm ci`)
JS = f"""
import {{ convertFile }} from "{(CLONES / 'asciidoctor.js/packages/core/src/index.js').as_uri()}";
const args = process.argv.slice(2);
const to_dir = args[args.indexOf("-D") + 1];
for (const file of args.slice(args.indexOf("-D") + 2)) {{
  await convertFile(file, {{
    ...{{ safe: "unsafe", standalone: true, to_dir }},
    attributes: {{ "source-highlighter": null }},
  }});
}}
"""


def run(command, cwd):
    """The seconds and the peak memory (MB) of a command."""
    start = time.perf_counter()
    child = subprocess.Popen(command, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    messages = child.stderr.read()
    _, status, usage = os.wait4(child.pid, 0)
    seconds = time.perf_counter() - start
    child.returncode = os.waitstatus_to_exitcode(status)
    if child.returncode:
        sys.exit(f"{' '.join(map(str, command))[:300]}\n{messages.decode()[-2000:]}")
    unit = 1 if sys.platform == "darwin" else 1024
    return seconds, usage.ru_maxrss * unit / 1e6


def best(command, cwd, runs):
    run(command, cwd)
    results = [run(command, cwd) for _ in range(runs)]
    return min(r[0] for r in results), min(r[1] for r in results)


def ms(seconds):
    return f"{seconds * 1000:,.1f} ms" if seconds < 1 else f"{seconds:,.2f} s"


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--no-pdf", action="store_true")
    parser.add_argument("--no-epub", action="store_true")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--release", "--quiet", "--workspace"], cwd=ROOT, check=True)
    work = Path(tempfile.mkdtemp(prefix="asciidocrs-benchmark-"))
    out = work / "out"
    out.mkdir()
    (work / "hello.adoc").write_text("= Hello\n\nA *short* document.\n")
    (work / "asciidoctor.mjs").write_text(JS)
    text = (CLONES / "asciidoctor.org/docs/asciidoc-writers-guide.adoc").read_text()
    # its includes and images are in its clone; without them, only its text is measured
    guide = "\n".join(l for l in text.split("\n") if not l.startswith(("include::", "image::")))
    (work / "guide.adoc").write_text(guide)
    header, body = guide.split("\n== ", 1)
    (work / "long.adoc").write_text(header + "".join(f"\n== {body}\n" for _ in range(10)))
    docs = sorted((CLONES / "asciidoctor/docs").rglob("*.adoc"))
    lines = {n: (work / f"{n}.adoc").read_text().count("\n") for n in ("guide", "long")}
    off = ["-a", "source-highlighter!"]

    def table(title, tools, files):
        print(f"\n{title}")
        print(f"  {'':16}{'cold':>12}{'':>9}{'memory':>11}{'warm':>12}")
        first = first_warm = None
        for name, command in tools.items():
            command = [*command, *off, "-D", str(out)]
            seconds, memory = best([*command, *files], work, args.runs)
            # warm: what one more conversion costs once the process has done ten
            ten, _ = best([*command, *(files * 10)], work, args.runs)
            thirty, _ = best([*command, *(files * 30)], work, args.runs)
            warm = (thirty - ten) / 20
            first, first_warm = first or seconds, first_warm or warm
            print(
                f"  {name:16}{ms(seconds):>12}{seconds / first:>8.1f}x{memory:>8.0f} MB"
                f"{ms(warm):>12}{warm / first_warm:>8.1f}x",
                flush=True,
            )

    table("HTML, 3 lines", HTML, ["hello.adoc"])
    table(f"HTML, {lines['guide']:,} lines", HTML, ["guide.adoc"])
    table(f"HTML, {lines['long']:,} lines", HTML, ["long.adoc"])
    table(f"HTML, the {len(docs)} files of Asciidoctor's documentation", HTML, [str(d) for d in docs])
    if not args.no_pdf:
        table(f"PDF, {lines['guide']:,} lines", PDF, ["guide.adoc"])
    if not args.no_epub:
        table(f"EPUB, {lines['guide']:,} lines", EPUB, ["guide.adoc"])
    shutil.rmtree(work)


if __name__ == "__main__":
    main()
