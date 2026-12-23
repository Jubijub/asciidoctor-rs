# Asciidoc-RS

## Goals

The goals of this project are to:
- build an asciidoc parser library in Rust, than can build a lossless AST.
- build an asciidoctor-rs CLI that can ingest asciidoc document, and output HTML 5, DocBook 5, man(ual) pages, PDF, and EPUB 3 formats, leveraging the parser library above. Shiki.style should be usable as a code syntax highlighter.
- build an asciidocrs-format CLI that can format an asciidoc document, similar to how Prettier for JS, mdformat for markdown or Ruff for Python work.
- build an asciidocrs-lint CLI that can lint an asciidoc document, similar to how ESlint for JS, markdownlint for markdown, or Ruff (as a linter) for Python work.
- build a language server (LSP) on the linter and the formatter, and a VS Code extension using it.

This projects stems from my frustration with the current Asciidoc toolchain, which has no formatter/linter. I also would like prettier code syntax highlighting, and I consider [Shiki](https://shiki.style/) the best alternative available for this.

## Resources
This `asciidoctor-rs` project is cloned in a repository that contains other clones of projects of interest:

* `../asciidoc-lang` : cloned from `https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-lang`, it contains the formal asciidoc language specification (they built an Eclipse project for this). This specification should be used as the basis, and this project should host an annotated copy of it (that is, everytime we find a gap with the specification, either between the spec or the implementation, or the spec/implementation and what needs to be done to get a lossless AST, it should be annotated in our copy of the doc).
* `../asciidoc-tck`: cloned from `https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-tck` (Asciidoc Test Compatibility Kit), it's the formal test harness. It seems to enable a test suite like `node harness/bin/asciidoc-tck.js cli --adapter-command /path/to/impl`
* `../asciidoctor`: cloned from `https://github.com/asciidoctor/asciidoctor`, it's the official Ruby implementation of asciidoctor. I consider this the ultimate source of truth of how asciidoctor should be parsed, if anything disagrees with that implementation, we should annotate this in the doc.
* `../asciidoctor-pdf`: cloned from `https://github.com/asciidoctor/asciidoctor-pdf`, the Ruby PDF converter (on Prawn). It is the reference for the `asciidocrs-pdf` binary of this project: its theme format (`data/themes/*.yml`, `lib/asciidoctor/pdf/theme_loader.rb`), its default fonts (`data/fonts`, OFL) and its layout rules (`lib/asciidoctor/pdf/converter.rb`). Added 2026-12-16.
* `../asciidoctor-epub3`: cloned from `https://github.com/asciidoctor/asciidoctor-epub3`, the Ruby EPUB 3 converter, the reference for the `asciidocrs-epub` binary: its markup (`lib/asciidoctor-epub3/converter.rb`), styles and fonts (`data`). Added 2026-12-22.
* `../asciidoctor.js`: cloned from `https://github.com/asciidoctor/asciidoctor.js`, it's the official Javascript implementation of asciidoctor. Since it was ported from the Ruby implementation, I consider this a derivation, but not the official source of truth. Still, it can be interesting to have a second implementation to see how things differ.
* `../asciidoctor-vscode`: cloned from `https://github.com/asciidoctor/asciidoctor-vscode`, the official VS Code extension (TypeScript, on Asciidoctor.js), the reference for what `editors/vscode` offers. Added 2026-12-22.
* `../asciidoctor.org`: cloned from `https://github.com/asciidoctor/asciidoctor.org/tree/main`, the subdirectory `docs` is the official asciidoc documentation. It's also a large repository of .adoc files that probably exercise all the main aspects of the spec, and can be compared with how the doc is rendered online https://asciidoctor.org/docs/ .

Read the data from the clones, not online.
Sync them regularly so the work incorporates the latest upstream changes: `scripts/sync-upstream.sh` fast-forwards each clone on `main` and lists the new commits. After a sync, review those commits (spec changes can contradict Asciidoctor: record that in `docs/parser.adoc`; a fix of a bug listed in "Bugs of Asciidoctor we have too, on purpose" in `docs/design.adoc` is ours to make too), then rerun `tck/run-tck.sh all` and `cargo test`.

## Workflow

- Commit straight to `main`; there is one implementor, so no feature branches. Claude signs commits with its own key (`~/.ssh/id_ed25519_sk_claude`, no touch needed), so it commits whenever useful without asking. That key only signs: pushing goes through the user's YubiKey, so ask before pushing (from a remote iPhone session, leave the push for when the user is at the desk).
- Follow Asciidoctor (Ruby) over the spec when they disagree; the only exception is when that would prevent a complete syntax tree (see `docs/parser.adoc`).

## Tooling
- the project can use >= Rust 1.99
- `.github/workflows/ci.yml` runs the tests on Linux and Windows at each push; `.github/workflows/release.yml` builds the six commands (profile `dist`) for Windows, Linux and macOS at a tag `v<version>` and drafts a GitHub release (`about.toml`: the licences of the dependencies, with `cargo about`).
- `docs/setup.adoc` explains how to set up the workspace (clones, toolchains on Arch and macOS) and how to drive Claude Code on the Mac mini from the iPhone via Remote Control. Keep it current when setup steps change.
- Node.js (>= 25.8, for the TCK harness and Asciidoctor.js) and Ruby (for Asciidoctor) are installed system-wide (Arch: `nodejs`, `npm`, `ruby`). Installing system packages needs `sudo`, which asks for a password: ask the user to run it.

## The Rust workspace

- Names (decided 2026-12-21, for publishing): crates and commands are `asciidocrs-*` (`asciidoc-parser` and `asciidoctor` are taken on crates.io): crates `asciidocrs-parser`, `asciidocrs-html`, `asciidocrs-pdf`, `asciidocrs-epub`, `asciidocrs-format`, `asciidocrs-lint`, `asciidocrs-lsp`; commands `asciidocrs` (HTML, Asciidoctor's options), `asciidocrs-pdf`, `asciidocrs-epub`, `asciidocrs-format`, `asciidocrs-lint`, `asciidocrs-lsp`. The project stays asciidoctor-rs; the configuration file stays `asciidoc.toml`.

- `crates/asciidocrs-parser`: the lossless parser (rowan syntax tree, typed AST in `ast.rs`, ASG lowering in `asg.rs`). `crates/asciidocrs-tck-adapter`: its TCK adapter. Design, the Asciidoctor behaviours it follows, status and gaps are in `docs/parser.adoc`; keep that file current when the parser changes.
- `docs/design.adoc` is the short design document: goals, decisions (dependencies included), the measured differences with Ruby and with the spec, the open todo. Keep it current: a new decision, a new known difference, a remeasured number or a todo done goes there. `docs/install.adoc` is the user's install and build guide; `README.md` the front page.
- `docs/internals.adoc` holds the implementation notes of the converters, the formatter, the linter and the language server (how things work, for someone who changes the code); keep it current. Decisions and differences go to `docs/design.adoc`, not there.
- `cargo test` runs unit tests, `tests/asg.rs` (block structure of tricky cases, checked against the Ruby adapter) and `tests/lossless.rs` (tree text == source over hand-written cases, every `.adoc` of the sibling clones (also with their includes expanded), the AsciiDoc inputs of Asciidoctor's test suite, and random line sequences). `cargo clippy --all-targets` and `cargo fmt` must be clean.
- Every behaviour should match Asciidoctor (Ruby). To check one, run the Rust and Ruby adapters on the same request and compare without `location` (see "Checking against Asciidoctor" in `docs/parser.adoc`). Each recognizer in `lines.rs` names the `rx.rb` regex it mirrors.
- `scripts/compare-with-ruby.py corpus|tests|all` compares the block structure with Ruby's over every `.adoc` of the sibling clones and over the AsciiDoc inputs of Asciidoctor's own test suite (`../asciidoctor/test`, extracted by `scripts/extract-ruby-test-inputs.rb`); differences land in `target/compare-with-ruby/`. Rerun it after parser changes and after syncing the clones.
- `scripts/compare-asg-revisions.py REV` compares the whole ASG (with locations) of the adapter at git revision `REV` with the working tree's, over the corpus: run it before committing a parser or model refactoring.
- `crates/asciidocrs-html`: the HTML 5 converter (`html5.rs`, one function per `convert_*` method of Ruby's `html5.rb`) and the `asciidocrs` CLI (`cargo run -p asciidocrs-html -- -s -o - doc.adoc`). `scripts/compare-html-with-ruby.py [--standalone] [--tests]` compares its output with Ruby's over the corpus (`--tests`: over the AsciiDoc inputs of Asciidoctor's test suite) (differences in `target/compare-html/`); rerun it after converter or model changes.
- `asciidocrs -b docbook5` writes DocBook 5 (`crates/asciidocrs-html/src/html5/docbook5.rs`, the `db_*` methods of the HTML converter); `scripts/compare-html-with-ruby.py --docbook` compares it with Ruby's.
- `asciidocrs -b manpage` writes man pages (`crates/asciidocrs-html/src/manpage.rs`, one function per `convert_*` method of Ruby's `manpage.rb`); `scripts/compare-manpage-with-ruby.py` compares them with Ruby's (differences in `target/compare-manpage/`).
- `crates/asciidocrs-format`: the formatter and the `asciidocrs-format` CLI (`cargo run -p asciidocrs-format -- --check FILE`), and the `asciidoc.toml` configuration shared with the linter; `tests/corpus.rs` formats the whole corpus. Design in `docs/design.adoc`, mechanics in `docs/internals.adoc`.
- `crates/asciidocrs-lint`: the linter and the `asciidocrs-lint` CLI (`--list-rules`); `tests/formatted.rs` checks that it agrees with the formatter.
- `crates/asciidocrs-lsp`: the language server (`asciidocrs-lsp`, on the linter and the formatter); `tests/lsp.rs` drives it. `editors/vscode`: the VS Code extension using it (`npm install && npm test`, with `VSCODE_PATH` set to the `Code` executable of an installed VS Code), in place of the Asciidoctor extension (`../asciidoctor-vscode`): compare with it after a sync. In the browser the server is WebAssembly (`crates/asciidocrs-lsp/src/wasm.rs`, `editors/vscode/src/web`): `npm run test:web`.
- `crates/asciidocrs-pdf`: the PDF converter and the `asciidocrs-pdf` CLI, following `../asciidoctor-pdf`. `scripts/compare-pdf-themes-with-ruby.py` compares its theme loader with Ruby's over the bundled and fixture themes.
- `crates/asciidocrs-epub`: the EPUB 3 packaging and the `asciidocrs-epub` CLI; the XHTML is written by `crates/asciidocrs-html/src/html5/epub3.rs` (the `ep_*` methods of the HTML converter). `tests/spec.rs` checks what the specs of `../asciidoctor-epub3` expect, over its fixtures. `scripts/compare-epub-with-ruby.py [--tests]` compares its output with Ruby's (gems `gepub`, `mime-types`, `sass`; differences in `target/compare-epub/`). `scripts/epubcheck.py` checks its output with EPUBCheck (`brew install epubcheck`).
- `scripts/benchmark.py` times the converters next to Ruby's and Asciidoctor.js; rerun it after changes to the inline parser or the model (cold and warm; results in `docs/design.adoc`, "Speed", and in the "Speed" section of `README.md`).
- `cargo run --example dump_tree -- $'= T\n\ntext'` prints the syntax tree.
- `scripts/showcase.py` renders the snippets of `docs/showcase` (HTML, man pages and PDF next to Ruby's, the formatter, the linter) into `target/showcase/index.html`; keep a snippet there for each known difference (`--differences`: a page of these alone, HTML and PDF).

## Running the TCK against the reference implementations

`tck/` holds TCK adapters for Asciidoctor (Ruby) and Asciidoctor.js, which give a baseline of what the reference implementations do for any TCK test. Full details (prerequisites, tested revisions, design, limitations) are in `tck/README.adoc`; read it before changing the adapters.

```sh
tck/run-tck.sh ruby    # Asciidoctor (Ruby)
tck/run-tck.sh js      # Asciidoctor.js
tck/run-tck.sh rs      # asciidoctor-rs
tck/run-tck.sh all     # all three; extra args go to the TCK, e.g. --tests ../asciidoc-tck/tests/block/paragraph
```

- No `npm ci` / `gem install` is needed: the TCK harness uses only Node built-ins, and the adapters load both implementations straight from the sibling clones (`../asciidoctor/lib`, `../asciidoctor.js/packages/core/src`).
- An adapter reads `{"contents", "path", "type": "block"|"inline"|"preprocessor", "options": {"attributes"}}` as JSON on stdin (schema: `../asciidoc-tck/harness/schema/input.json`). It prints the ASG (schema: `../asciidoc-lang/asg/schema.json`) as JSON on stdout, or for `preprocessor` the output lines with their provenance (`../asciidoc-tck/harness/schema/preprocessor-output.json`). Call one directly to debug a single case: `echo '{"contents":"*s*","path":"x.adoc","type":"inline"}' | node tck/adapters/asciidoctor-js/adapter.js`.
- `adapter.rb` and `adapter.js` follow the same logic and must give identical ASGs; keep them in step. A disagreement between them is either a Ruby/JS behavioral difference or an adapter bug.
- Neither implementation produces an ASG. The adapters walk the Asciidoctor AST, use a custom converter to turn inline substitutions into nodes, and recover what Asciidoctor discards (span form, header attribute entries, block delimiters) through small hooks. They don't emit `location`, because Asciidoctor doesn't track columns or end positions, so the TCK compares without locations. The reference runs therefore say nothing about locations, which asciidoctor-rs must still get right.
- Pass the adapter to the TCK with `--adapter-command "<cmd>"`. With more than two positional arguments the TCK CLI runs nothing and still exits 0.
- The sibling clones track upstream `main`; nothing is pinned. After `scripts/sync-upstream.sh`, rerun the TCK and adapt the adapters and the baseline in `tck/README.adoc`.
- `tck/run-tck.sh rs` runs the TCK against asciidoctor-rs (it builds the adapter first).
- Baseline as of 2026-12-22 (129 tests): asciidoctor-rs and Ruby pass the same 91, JS 85. The 38 common failures are all in `preprocessor/ifeval`: SDR-9 contradicts Asciidoctor, and we follow Ruby. A failure elsewhere is a regression. See `tck/README.adoc`.
