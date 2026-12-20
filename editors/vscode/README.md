# AsciiDoc linter and formatter (asciidoctor-rs)

A VS Code client of `asciidoc-lsp`, the language server of
[asciidoctor-rs](https://github.com/Jubijub/asciidoctor-rs):

- diagnostics from `asciidoc-lint`, as you type (the rules and their codes:
  `asciidoc-lint --list-rules`);
- *Format Document* with `asciidoc-format`, which checks that the document means the same
  after formatting;
- quick fixes: fix with the formatter, or turn a rule off for the next line or the file
  (an `// asciidoc-lint-disable-next-line ADxxx` comment);
- the outline (sections), and go to definition from a cross reference or an `include::`.

Both tools read the nearest `asciidoc.toml` above the document.

It works alongside the Asciidoctor extension (`asciidoctor.asciidoctor-vscode`), which
gives the preview and the highlighting; turn off that extension's own formatting or
linting if both show.

## Install

```sh
cargo install --path crates/asciidoc-lsp     # puts asciidoc-lsp on PATH
cd editors/vscode && npm install && npx @vscode/vsce package
code --install-extension asciidoc-rs-0.1.0.vsix
```

Or set `asciidoc-rs.server.path` to the executable.

## Develop

`npm run compile`, then *Run Extension* from VS Code on this folder. `npm test` runs the
test in an isolated VS Code (set `VSCODE_PATH` to the `Code` executable of an installed one),
against the debug build of the server (`cargo build -p asciidoc-lsp` first).
