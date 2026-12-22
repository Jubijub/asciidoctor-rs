# AsciiDoc in VS Code (asciidoctor-rs)

AsciiDoc in VS Code with [asciidoctor-rs](https://github.com/Jubijub/asciidoctor-rs), in place
of the Asciidoctor extension: it does what that one does (the exceptions are below), and it
lints and formats.

- **Preview** (`Cmd+Shift+V`, or `Cmd+K V` beside the editor), updated as you type, block by
  block. It scrolls with the editor and marks the block of the cursor; a double click goes to
  the source. Locked previews stay on their document. Four styles (the editor's colours,
  Asciidoctor, Antora, GitHub), or your own stylesheets. Formulas, Mermaid and PlantUML
  diagrams are drawn without a network; the other diagrams by a Kroki server, if you turn it on.
- **Exports** to HTML (`Cmd+Alt+S`), PDF, EPUB 3 and DocBook 5. The PDF comes from asciidoctor-rs;
  `asciidoctor-pdf` and `wkhtmltopdf` can be chosen instead.
- **Diagnostics** from `asciidocrs-lint`, as you type, with quick fixes, and *Format Document*
  with `asciidocrs-format`, which checks that the document means the same afterwards. Both
  read the nearest `asciidoc.toml`. A `----` too many or missing is reported where it is
  likely to be, not at the end of the page, and the document isn't formatted until it is fixed.
- **Editing**: completion (attributes, cross references, files, citations; macros after their
  colon: `kbd:`; blocks from their first line: `----`, `|===`, `[`), snippets (`table`,
  `source`... then `Tab`, or `Ctrl+Space` for the list), go to definition, hover, links, the
  outline, the symbols of the workspace, folding, bold, italic and
  monospace (`Cmd+B`, `Cmd+I`, `Cmd+M`), images dropped and pasted.
- **Antora**: the references, images and attributes of its components (*Enable Antora support
  in this workspace*), and `.asciidoctorconfig` files.
- A cheat sheet of AsciiDoc.

On Linux and Windows, `Ctrl` stands for `Cmd`.

## Coming from the Asciidoctor extension

Disable it (both would preview, complete and highlight). Your settings still work: a setting
`asciidocrs.x` that isn't set takes the value of `asciidoc.x`. The commands keep their
`asciidoc.*` names too, for your key bindings.

What differs:

- the PDF engine is asciidoctor-rs's by default, not `asciidoctor-pdf`;
- code is highlighted with the themes of VS Code (`:source-highlighter: shiki`), unless the
  document sets another highlighter;
- extensions of Asciidoctor.js (`.asciidoctor/lib`) and templates (`.asciidoctor/templates`)
  aren't supported: they run in Asciidoctor.js;
- it needs the server, a native program: no VS Code for the Web;
- `asciidoctor-pdf` has to be installed for its engine: the extension doesn't do it with
  Bundler.

## Install

```sh
cargo install --path crates/asciidocrs-lsp     # puts asciidocrs-lsp on PATH
cd editors/vscode && npm install && npm run package
code --install-extension asciidocrs-0.1.0.vsix
```

Or set `asciidocrs.server.path` to the executable.

## Develop

`npm run assets` (once: MathJax, Mermaid... into `media/vendor`) and `npm run compile`, then
*Run Extension* from VS Code on this folder. `npm test` runs the test in an isolated VS Code
(set `VSCODE_PATH` to the `Code` executable of an installed one), against the debug build of
the server (`cargo build -p asciidocrs-lsp` first); with `SCREENSHOTS` set to a folder, it
puts pictures of the previews there.

The work of others it includes is listed in `THIRD-PARTY-NOTICES`.
