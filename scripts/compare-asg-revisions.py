#!/usr/bin/env python3
"""Compares the whole ASG (locations included) of two builds of the TCK adapter.

    scripts/compare-asg-revisions.py REV    # the adapter at git revision REV vs the working tree

Run it before committing a refactoring of the parser or the model: an unexpected difference is
a regression. It builds REV in a temporary worktree (target/asg-revision/), and the working
tree's adapter in release mode, then runs both on every .adoc of the sibling clones (as block
and as inline requests), the AsciiDoc inputs of Asciidoctor's test suite and the TCK inputs.
"""
import json, pathlib, subprocess, sys, importlib.util
from concurrent.futures import ThreadPoolExecutor
REPO = pathlib.Path("/Users/jubi/Projects/asciidoc-next-gen/asciidoctor-rs")
spec = importlib.util.spec_from_file_location("cmp", REPO / "scripts/compare-with-ruby.py")
cmp = importlib.util.module_from_spec(spec); spec.loader.exec_module(cmp)
rev = sys.argv[1]
work = REPO / "target/asg-revision"
subprocess.run(["git", "worktree", "remove", "--force", str(work / "tree")], cwd=REPO, capture_output=True)
subprocess.run(["git", "worktree", "add", "-q", "--detach", str(work / "tree"), rev], cwd=REPO, check=True)
build = ["cargo", "build", "-q", "--release", "-p", "asciidocrs-tck-adapter"]
subprocess.run(build, cwd=work / "tree", env={**__import__("os").environ, "CARGO_TARGET_DIR": str(work / "target")}, check=True)
subprocess.run(build, cwd=REPO, check=True)
subprocess.run(["git", "worktree", "remove", "--force", str(work / "tree")], cwd=REPO, check=True)
old = str(work / "target/release/asciidocrs-tck-adapter")
new = str(REPO / "target/release/asciidocrs-tck-adapter")
def cases():
    for label, contents, cwd in cmp.corpus():
        yield ("block", label, contents, cwd); yield ("inline", "inline:" + label, contents, cwd)
    for label, contents, cwd in cmp.test_inputs():
        yield ("block", label, contents, cwd)
    for p in sorted((REPO.parent / "asciidoc-tck/tests").rglob("*-input.adoc")):
        yield ("inline" if "/inline/" in str(p) else "block", str(p), p.read_text(), p.parent)
def run(case):
    t, label, contents, cwd = case
    req = json.dumps({"contents": contents, "path": "doc.adoc", "type": t})
    outs = [subprocess.run([b], input=req, capture_output=True, text=True, timeout=60, cwd=cwd).stdout for b in (old, new)]
    return label, outs[0] == outs[1]
with ThreadPoolExecutor(10) as pool:
    res = list(pool.map(run, list(cases())))
diffs = [l for l, same in res if not same]
print(f"{len(res)-len(diffs)} of {len(res)} identical"); print("\n".join(diffs[:30]))
