# asciidoctor-rs
Port of Asciidoctor to Rust. Tries to stick to the [asciidoc-lang](https://gitlab.eclipse.org/eclipse/asciidoc-lang/asciidoc-lang.git) specification, with a view to produce a lossless syntax tree, that will be used to enable formatting/linting.

## Setup

See [docs/setup.adoc](docs/setup.adoc) to set up a workspace (sibling clones, toolchains on Linux and macOS, remote use from an iPhone), and [tck/README.adoc](tck/README.adoc) to run the AsciiDoc TCK against the reference implementations.

## Status

`crates/asciidocrs-parser` is a lossless AsciiDoc parser: its syntax tree holds every byte of the source, with a typed AST on top and a lowering to the AsciiDoc ASG. It passes the AsciiDoc TCK (48/48, locations included). See [docs/parser.adoc](docs/parser.adoc) for the design, the coverage and what is missing.

```sh
cargo test                 # unit, ASG and losslessness tests
tck/run-tck.sh rs          # the AsciiDoc TCK
```

## Using it

[docs/highlighting.adoc](docs/highlighting.adoc): highlighting code, choosing a theme, adding one of VS Code.
