# asciidoctor-rs

An AsciiDoc toolchain in Rust: converters that give the output of [Asciidoctor](https://asciidoctor.org), and what AsciiDoc lacked, a formatter, a linter and a language server.

| Command | What it does |
| --- | --- |
| `asciidocrs` | Converts to HTML 5, DocBook 5 and man pages, with the options of `asciidoctor` |
| `asciidocrs-pdf` | Converts to PDF, with the themes of asciidoctor-pdf |
| `asciidocrs-epub` | Converts to EPUB 3, as asciidoctor-epub3 does |
| `asciidocrs-format` | Formats documents, and checks that they still mean the same |
| `asciidocrs-lint` | Reports problems of style and of meaning |
| `asciidocrs-lsp` | The language server; [`editors/vscode`](editors/vscode) is a VS Code extension on it |

- Each command is one program: no Ruby, Node.js or Java to install, and the fonts and themes are inside.
- Asciidoctor (Ruby) is the reference: over about a thousand documents of the Asciidoctor projects, the HTML is the same for 997 of 1003, and the PDFs have the same pages.
- Fast to start and light: see [Speed](#speed).
- Code is highlighted with the grammars and themes of VS Code (`:source-highlighter: shiki`), in HTML, PDF and EPUB.
- Underneath, a parser that keeps every byte of the source in its syntax tree, which is what makes the formatter and the linter possible.

Ruby extensions are not run. [docs/design.adoc](docs/design.adoc) lists this and the other differences.

The project is not published yet: nothing is on crates.io or in the VS Code Marketplace.

## Install

[docs/install.adoc](docs/install.adoc) has the details for Windows, Linux and macOS. In short, with [Rust](https://rustup.rs) 1.99 or later:

```sh
git clone https://github.com/Jubijub/asciidoctor-rs.git
cd asciidoctor-rs
cargo install --locked --path crates/asciidocrs-html     # asciidocrs
cargo install --locked --path crates/asciidocrs-pdf      # and so on: -epub, -format, -lint, -lsp
```

## Use

```sh
asciidocrs doc.adoc                 # doc.html
asciidocrs -b docbook5 doc.adoc     # doc.xml
asciidocrs-pdf doc.adoc             # doc.pdf
asciidocrs-epub doc.adoc            # doc.epub
asciidocrs-format --check .         # the files that the formatter would change
asciidocrs-lint .                   # report problems
```

Each command explains its options with `--help`. The formatter and the linter read the nearest `asciidoc.toml`.

## Speed

Measured with `scripts/benchmark.py` on an Apple M6, against Asciidoctor on Ruby 4.0 (without and with its YJIT compiler) and Asciidoctor.js on Node.js 26, each from its upstream `main`; the best of five runs, without code highlighting.

Every case is timed twice, because the two answer different questions:

- **cold**: the command run once on the document, as from a shell or a build script. Starting the program and loading the converter are part of it.
- **warm**: what one more conversion costs in a process that has already done ten, once the just-in-time compilers of Ruby and Node.js have done their work. This is what a server or a site generator that keeps the converter loaded pays.

| | asciidoctor-rs | Ruby | Ruby, YJIT | Asciidoctor.js |
| --- | ---: | ---: | ---: | ---: |
| **HTML**, 3 lines, cold | 3 ms | 38 ms | 41 ms | 49 ms |
| **HTML**, 2,290 lines, cold | 8 ms | 48 ms | 137 ms | 91 ms |
| the same, warm | 4.1 ms | 9.2 ms | 8.1 ms | 5.0 ms |
| **HTML**, 22,433 lines, cold | 43 ms | 128 ms | 224 ms | 142 ms |
| the same, warm | 37 ms | 94 ms | 72 ms | 38 ms |
| **HTML**, 100 files, cold | 41 ms | 108 ms | 297 ms | 145 ms |
| the same, warm | 35 ms | 70 ms | 54 ms | 34 ms |
| **PDF**, 2,290 lines, cold | 35 ms | 659 ms | 1.11 s | - |
| the same, warm | 28 ms | 502 ms | 388 ms | - |
| **EPUB**, 2,290 lines, cold | 18 ms | 241 ms | 527 ms | - |
| the same, warm | 14 ms | 98 ms | 90 ms | - |
| Peak memory, HTML, 2,290 lines | 10 MB | 26 MB | 32 MB | 66 MB |

What this says:

- From the command line, asciidoctor-rs is 3 to 12 times faster than Asciidoctor for HTML, and about 19 times for PDF and 14 for EPUB: it has nothing to load.
- Warm, the gap for HTML narrows to about 2 times against Ruby, and **Asciidoctor.js is as fast**: V8 compiles Asciidoctor's regular expressions very well. The PDF and EPUB converters stay 7 to 18 times faster warm.
- It uses less than half the memory of Ruby, and a sixth of Node.js's.

## Documentation

| | |
| --- | --- |
| [docs/install.adoc](docs/install.adoc) | Installing, building, shell completions, the VS Code extension |
| [docs/highlighting.adoc](docs/highlighting.adoc) | Highlighting code, choosing a theme, adding one of VS Code |
| [editors/vscode/README.md](editors/vscode/README.md) | The VS Code extension |
| [docs/design.adoc](docs/design.adoc) | Goals, decisions and dependencies, differences with Asciidoctor and with the specification, open work |
| [docs/parser.adoc](docs/parser.adoc), [docs/internals.adoc](docs/internals.adoc) | Implementation notes: the parser; the converters and the tools |
| [docs/setup.adoc](docs/setup.adoc) | A workspace to work on the project: the reference implementations next to it, the comparison scripts |
| [tck/README.adoc](tck/README.adoc) | The AsciiDoc TCK, run against this project and the reference implementations |

## Develop

```sh
cargo test                      # the tests
cargo clippy --all-targets      # must be clean, as cargo fmt
tck/run-tck.sh rs               # the AsciiDoc TCK (needs the workspace of docs/setup.adoc)
```

## Licence

[MIT](LICENSE), as Asciidoctor. The programs hold fonts and data under their own licences: see `crates/asciidocrs-pdf/data/README.adoc`, `crates/asciidocrs-epub/data/README.adoc` and `crates/asciidocrs-lsp/NOTICE`. The licences of the Rust dependencies are gathered for a release with `cargo about` (`about.toml`).
