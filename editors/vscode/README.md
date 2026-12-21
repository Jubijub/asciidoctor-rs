# AsciiDoc linter and formatter (asciidoctor-rs)

AsciiDoc in VS Code with [asciidoctor-rs](https://github.com/Jubijub/asciidoctor-rs), on its
own (it doesn't need the Asciidoctor extension):

- syntax highlighting (the TextMate grammar of the Asciidoctor extension, MIT: see
  `syntaxes/NOTICE`), comment toggling, brackets;
- a preview rendered by asciidoctor-rs, the HTML it gives on the command line and under Hugo,
  with Asciidoctor's default stylesheet: *Open Preview* (`Cmd+Shift+V`) or *to the Side*
  (`Cmd+K V`, or the button of the editor's title bar). It follows the active AsciiDoc
  editor and updates as you type; images resolve from the document's folder, `#` links
  scroll, other links open in the browser;
- diagnostics from `asciidocrs-lint`, as you type (the rules and their codes:
  `asciidocrs-lint --list-rules`);
- *Format Document* with `asciidocrs-format`, which checks that the document means the same
  after formatting;
- quick fixes: fix with the formatter, or turn a rule off for the next line or the file
  (an `// asciidocrs-lint-disable-next-line ADxxx` comment);
- the outline (sections), and go to definition from a cross reference or an `include::`.

Both tools read the nearest `asciidoc.toml` above the document.

With the Asciidoctor extension (`asciidoctor.asciidoctor-vscode`) installed too, both
highlight and both preview (theirs with Asciidoctor.js): disable one of them.

## Install

```sh
cargo install --path crates/asciidocrs-lsp     # puts asciidocrs-lsp on PATH
cd editors/vscode && npm install && npx @vscode/vsce package
code --install-extension asciidocrs-0.1.0.vsix
```

Or set `asciidocrs.server.path` to the executable.

## Develop

`npm run compile`, then *Run Extension* from VS Code on this folder. `npm test` runs the
test in an isolated VS Code (set `VSCODE_PATH` to the `Code` executable of an installed one),
against the debug build of the server (`cargo build -p asciidocrs-lsp` first).
