// The test run inside VS Code: the features of the server, then those of the extension: the
// previews (looked into), the images, the marks, the exports.

import * as assert from "assert";
import * as fs from "fs";
import * as path from "path";
import * as vscode from "vscode";

import { Images } from "../images";
import { expand } from "../settings";
import { inPreview, screenshot } from "./webview";

async function until<T>(
  what: string,
  get: () => T | undefined | Promise<T | undefined>,
  ms = 20000,
): Promise<T> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const value = await get();
    if (value !== undefined) {
      return value;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`timed out waiting for ${what}`);
}

export async function run(): Promise<void> {
  const folder = vscode.workspace.workspaceFolders![0].uri.fsPath;
  const uri = vscode.Uri.file(path.join(folder, "sample.adoc"));
  const document = await vscode.workspace.openTextDocument(uri);
  await vscode.window.showTextDocument(document);
  assert.strictEqual(document.languageId, "asciidoc");

  const diagnostics = await until("diagnostics", () => {
    const found = vscode.languages.getDiagnostics(uri);
    return found.length > 0 ? found : undefined;
  });
  const codes = diagnostics.map((d) => String(d.code)).sort();
  assert.deepStrictEqual(codes, ["AD001", "AD010", "AD104"]);

  const edits = await vscode.commands.executeCommand<vscode.TextEdit[]>(
    "vscode.executeFormatDocumentProvider",
    uri,
    { tabSize: 2, insertSpaces: true },
  );
  assert.ok(edits && edits.length > 0, "edits");
  // the document as the edits leave it (VS Code may split one edit into several)
  const workspaceEdit = new vscode.WorkspaceEdit();
  workspaceEdit.set(uri, edits);
  assert.ok(await vscode.workspace.applyEdit(workspaceEdit));
  assert.strictEqual(document.getText(), "= Sample\n\nSee <<nowhere>>.\n\n* item\n");
  // leave the sample as it was
  await vscode.commands.executeCommand("workbench.action.files.revert");

  const symbols = await vscode.commands.executeCommand<vscode.DocumentSymbol[]>(
    "vscode.executeDocumentSymbolProvider",
    uri,
  );
  assert.strictEqual(symbols[0].name, "Sample");
  // the grammar: the title is a heading (VS Code's own test command, when it has it)
  const tokens = await vscode.commands
    .executeCommand<{ c: string; t: string }[]>("_workbench.captureSyntaxTokens", uri)
    .then(undefined, () => undefined);
  if (tokens) {
    const title = tokens.find((t) => t.c.includes("Sample"));
    assert.ok(title && title.t.includes("heading"), JSON.stringify(title));
  }

  // completion, links and folding, through the server
  const scratch = await vscode.workspace.openTextDocument({
    language: "asciidoc",
    content: ":product: X\n\n== One\n\nSee {pro\n\n----\na\nb\n----\n",
  });
  await vscode.window.showTextDocument(scratch);
  const list = await vscode.commands.executeCommand<vscode.CompletionList>(
    "vscode.executeCompletionItemProvider",
    scratch.uri,
    new vscode.Position(4, 8),
    "{",
  );
  assert.ok(list.items.some((i) => i.label === "product"), "attribute completion");
  const folds = await vscode.commands.executeCommand<vscode.FoldingRange[]>(
    "vscode.executeFoldingRangeProvider",
    scratch.uri,
  );
  assert.ok(folds.some((f) => f.start === 2), "a section folds");

  // bold toggles on the word under the cursor, and back
  const editor = vscode.window.activeTextEditor!;
  editor.selection = new vscode.Selection(2, 4, 2, 4);
  await vscode.commands.executeCommand("asciidocrs.toggleBold");
  assert.strictEqual(scratch.lineAt(2).text, "== *One*");
  editor.selection = new vscode.Selection(2, 5, 2, 5);
  await vscode.commands.executeCommand("asciidocrs.toggleBold");
  assert.strictEqual(scratch.lineAt(2).text, "== One");
  await vscode.commands.executeCommand("workbench.action.revertAndCloseActiveEditor");
  await typing();

  await preview(folder);
  await images(folder);
  await toggles();
  await exportAll(folder);
  await asciidoctor(folder);
  console.log("extension test passed");
}

/// Waits for an expression to be true in the preview of a document.
async function shows(name: string, expression: string): Promise<void> {
  let last: unknown;
  await until(`${name}: ${expression}`, async () => {
    last = await inPreview(name, expression).catch((error) => String(error));
    return last === true ? true : undefined;
  }).catch(async (error) => {
    const html = await inPreview<string>(name, "document.body.outerHTML.slice(0, 6000)");
    throw new Error(`${error.message} (${String(last)})\n${html}`);
  });
}

function previewTabs(): vscode.Tab[] {
  return vscode.window.tabGroups.all
    .flatMap((group) => group.tabs)
    .filter(
      (tab) =>
        tab.input instanceof vscode.TabInputWebview &&
        tab.input.viewType.includes("asciidocrs.preview"),
    );
}

async function edit(document: vscode.TextDocument, from: string, to: string): Promise<void> {
  const at = document.getText().indexOf(from);
  assert.ok(at >= 0, from);
  const change = new vscode.WorkspaceEdit();
  const range = new vscode.Range(document.positionAt(at), document.positionAt(at + from.length));
  change.replace(document.uri, range, to);
  assert.ok(await vscode.workspace.applyEdit(change));
}

async function preview(folder: string): Promise<void> {
  const document = await vscode.workspace.openTextDocument(path.join(folder, "preview.adoc"));
  const editor = await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  await vscode.commands.executeCommand("asciidocrs.previewToSide");
  await until("the preview", () => (previewTabs().length === 1 ? true : undefined));
  assert.strictEqual(previewTabs()[0].label, "Preview preview.adoc");

  // the page, and what its scripts draw
  const name = "preview.adoc";
  await shows(name, `document.querySelector("h1")?.textContent === "Preview"`);
  await shows(name, `document.querySelectorAll("#preview-root mjx-container").length === 2`);
  await shows(name, `!!document.querySelector(".mermaid svg")`);
  await shows(name, `!!document.querySelector(".plantuml svg")`);
  await shows(name, `document.querySelector("img").naturalWidth === 60`);
  await shows(name, `!!document.querySelector("pre code span[style]")`);
  await shows(
    name,
    `window.getComputedStyle(document.querySelector(".icon-note"), "::before").fontFamily.includes("FontAwesome")`,
  );
  await shows(name, `document.fonts.check("12px FontAwesome")`);
  await shows(name, `document.body.dataset.previewStyle === "vscode"`);
  await shows(name, `!document.getElementById("preview-warning")`);
  if (process.env.SCREENSHOTS) {
    fs.writeFileSync(path.join(process.env.SCREENSHOTS, "preview.png"), await screenshot());
  }

  // a setting of the Asciidoctor extension, which the workspace has
  await shows(
    name,
    `document.documentElement.style.getPropertyValue("--asciidoc-font-size") === "21px"`,
  );

  // an edit changes its block only
  const same = `["mermaid", "plantuml"].every((c) => document.querySelector("." + c).kept) && document.querySelector("mjx-container").kept`;
  await inPreview(
    name,
    `document.querySelectorAll(".mermaid, .plantuml, mjx-container").forEach((e) => { e.kept = true })`,
  );
  await edit(document, "Last paragraph.", "Final paragraph.\n\nOne more, stem:[x^2].");
  await shows(name, `document.body.textContent.includes("Final paragraph.")`);
  await shows(name, `document.querySelectorAll("#preview-root mjx-container").length === 3`);
  await shows(name, same);
  await edit(document, "First paragraph", "Added.\n\nFirst paragraph");
  await shows(name, `document.body.textContent.includes("Added.")`);
  await shows(name, same);
  await shows(
    name,
    `document.querySelector("#_two").closest("[data-line]").dataset.line === "${document
      .getText()
      .split("\n")
      .indexOf("== Two")}"`,
  );
  // a diagram stays until its new version is drawn, and if it can't be
  await edit(document, "Alice -> Bob: hello", "Alice -> Bob: goodbye");
  await shows(name, `document.querySelector(".plantuml").textContent.includes("goodbye")`);
  await edit(document, "graph TD", "graph TD [");
  await shows(name, `!!document.querySelector(".preview-stale .mermaid svg")`);
  await edit(document, "graph TD [", "graph LR");
  await shows(name, `!!document.querySelector(".mermaid svg") && !document.querySelector(".preview-stale")`);
  // the code and its callouts
  await edit(document, "puts 1", "puts 12");
  await shows(name, `document.querySelector("pre code").textContent.startsWith("puts 12")`);

  // the block of the cursor
  const line = document.getText().split("\n").indexOf("NOTE: A note.");
  editor.selection = new vscode.Selection(line, 0, line, 0);
  await shows(name, `document.querySelector(".code-active-line")?.textContent.includes("A note.")`);

  // the preview and the editor scroll together
  const last = document.lineCount - 1;
  editor.revealRange(new vscode.Range(last, 0, last, 0), vscode.TextEditorRevealType.AtTop);
  await shows(name, "window.scrollY > 100");
  await new Promise((resolve) => setTimeout(resolve, 1500));
  await inPreview(
    name,
    `(window.dispatchEvent(new window.Event("wheel")), window.scrollTo(0, 0), true)`,
  );
  await until("the editor to scroll", () =>
    editor.visibleRanges[0].start.line === 0 ? true : undefined,
  );

  // a link to another document opens it in the preview, at its fragment
  await inPreview(name, `(document.querySelector('a[href^="other.adoc"]').click(), true)`);
  const other = "other.adoc";
  await shows(other, `document.querySelector("h1")?.textContent === "Other"`);
  assert.strictEqual(previewTabs()[0].label, "Preview other.adoc");
  // highlight.js, with the callouts and the markup of the code
  await shows(other, `!!document.querySelector("pre code .hljs-keyword")`);
  await shows(other, `document.querySelector("pre code strong").textContent === "b"`);
  await shows(other, `document.querySelector("pre code").textContent.startsWith("def a")`);
  await shows(other, `document.querySelectorAll("pre code .conum").length === 1`);

  // a locked preview stays, the other one follows the editor
  await vscode.commands.executeCommand("asciidocrs.lockedPreviewToSide");
  await until("the locked preview", () =>
    previewTabs().find((t) => t.label === "[Preview] preview.adoc"),
  );
  const third = await vscode.workspace.openTextDocument(path.join(folder, "other.adoc"));
  await vscode.window.showTextDocument(third, vscode.ViewColumn.One);
  await new Promise((resolve) => setTimeout(resolve, 500));
  assert.deepStrictEqual(previewTabs().map((t) => t.label).sort(), [
    "Preview other.adoc",
    "[Preview] preview.adoc",
  ]);

  // the settings: the style
  const settings = vscode.workspace.getConfiguration("asciidocrs");
  await settings.update("preview.defaultStyle", "github", vscode.ConfigurationTarget.Global);
  await shows(name, `document.body.dataset.previewStyle === "github"`);
  // SCREENSHOTS is a folder for pictures of each style
  if (process.env.SCREENSHOTS) {
    for (const style of ["asciidoctor", "antora", "github"]) {
      await settings.update("preview.defaultStyle", style, vscode.ConfigurationTarget.Global);
      await shows(name, `document.body.dataset.previewStyle === "${style}"`);
      await shows(name, `!!document.querySelector(".plantuml svg")`);
      fs.writeFileSync(path.join(process.env.SCREENSHOTS, `${style}.png`), await screenshot());
    }
  }
  await settings.update("preview.defaultStyle", undefined, vscode.ConfigurationTarget.Global);

  await vscode.commands.executeCommand("asciidocrs.showCheatSheet");
  await until("the cheat sheet", () =>
    previewTabs().find((t) => t.label === "[Preview] cheatsheet.adoc"),
  );
  await vscode.window.tabGroups.close(previewTabs());
  await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  await vscode.commands.executeCommand("workbench.action.files.revert");
}

/// Dropped and pasted images: a link to one of the project, a copy of another.
async function images(folder: string): Promise<void> {
  const document = await vscode.workspace.openTextDocument(path.join(folder, "preview.adoc"));
  await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  const client = () =>
    ({
      code2ProtocolConverter: { asUri: String },
      sendRequest: async () => ({
        imagesdir: "images",
        directory: path.join(folder, "images"),
        antora: false,
      }),
    }) as never;
  const provider = new Images(client);
  const end = new vscode.Position(document.lineCount - 1, 0);
  const drop = async (file: string) => {
    const data = new vscode.DataTransfer();
    data.set("text/uri-list", new vscode.DataTransferItem(vscode.Uri.file(file).toString()));
    return (await provider.provideDocumentDropEdits(document, end, data)) ?? [];
  };
  const value = (e: { insertText: string | vscode.SnippetString }) =>
    typeof e.insertText === "string" ? e.insertText : e.insertText.value;
  const linked = await drop(path.join(folder, "images", "box.svg"));
  assert.deepStrictEqual(linked.map(value), ["image::box.svg[]"]);
  const outside = path.join(folder, "..", "media", "preview-dark.svg");
  const copied = await drop(outside);
  assert.deepStrictEqual(copied.map(value), [
    "image::preview-dark.svg[]",
    "image::../../media/preview-dark.svg[]",
  ]);
  assert.ok(copied[0].additionalEdit);
  assert.deepStrictEqual(await drop(path.join(folder, "sample.adoc")), []);
}

async function toggles(): Promise<void> {
  const scratch = await vscode.workspace.openTextDocument({
    language: "asciidoc",
    content: "a word here\n\nfoobar\n",
  });
  const editor = await vscode.window.showTextDocument(scratch, vscode.ViewColumn.One);
  const toggle = async (mark: string, line: number, from: number, to: number) => {
    editor.selection = new vscode.Selection(line, from, line, to);
    await vscode.commands.executeCommand(`asciidocrs.toggle${mark}`);
    return scratch.lineAt(line).text;
  };
  assert.strictEqual(await toggle("Bold", 0, 1, 7), "a *word* here");
  assert.strictEqual(await toggle("Bold", 0, 2, 8), "a word here");
  assert.strictEqual(await toggle("Italic", 2, 1, 3), "f__oo__bar");
  assert.strictEqual(await toggle("Italic", 2, 3, 5), "foobar");
  assert.strictEqual(await toggle("Monospace", 1, 0, 0), "``");
  assert.strictEqual(editor.selection.active.character, 1);
  await vscode.commands.executeCommand("workbench.action.revertAndCloseActiveEditor");
}

async function exportAll(folder: string): Promise<void> {
  const document = await vscode.workspace.openTextDocument(path.join(folder, "other.adoc"));
  await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
  assert.strictEqual(
    expand("${relativeFileDirname}/${fileBasenameNoExtension}${unknown}", document.uri),
    "./other${unknown}",
  );
  const settings = vscode.workspace.getConfiguration("asciidocrs");
  const { Global } = vscode.ConfigurationTarget;
  await settings.update("pdf.askOutputLocation", false, Global);
  await settings.update("pdf.outputPath", "out/${fileBasenameNoExtension}-1.pdf", Global);
  const written = {
    exportHtml: ["other.html", "<!DOCTYPE html>"],
    exportDocbook: ["other.xml", "<?xml"],
    exportEpub: ["other.epub", "PK"],
    exportPdf: [path.join("out", "other-1.pdf"), "%PDF"],
  };
  try {
    for (const [command, [file, start]] of Object.entries(written)) {
      const output = await vscode.commands.executeCommand(`asciidocrs.${command}`);
      assert.strictEqual(output, path.join(folder, file));
      assert.ok(fs.readFileSync(path.join(folder, file), "utf8").startsWith(start), file);
    }
  } finally {
    await settings.update("pdf.askOutputLocation", undefined, Global);
    await settings.update("pdf.outputPath", undefined, Global);
    for (const [file] of Object.values(written)) {
      fs.rmSync(path.join(folder, file), { force: true });
    }
    fs.rmSync(path.join(folder, "out"), { recursive: true, force: true });
  }
}

/** What is suggested after a colon or a delimiter, and what choosing it writes. The widget
 * itself needs the window to have the focus, which a test can't count on. */
async function typing() {
  for (const [typed, label, expected] of [
    ["Press kbd:", "kbd:[]", "Press kbd:[Ctrl+C]"],
    ["----", "----", "----\n\n----"],
    ["[", "[source]", "[source,language]\n----\n\n----"],
    ["|==", "|===", "|===\n| Column | Column\n\n| cell | cell\n|==="],
  ]) {
    const document = await vscode.workspace.openTextDocument({
      language: "asciidoc",
      content: typed,
    });
    const editor = await vscode.window.showTextDocument(document);
    const list = await vscode.commands.executeCommand<vscode.CompletionList>(
      "vscode.executeCompletionItemProvider",
      document.uri,
      new vscode.Position(0, typed.length),
      typed.at(-1),
    );
    const item = list.items.find((i) => (i.label as string) === label);
    assert.ok(item, `${typed}: ${JSON.stringify(list.items.slice(0, 5))}`);
    const range = item.range as vscode.Range | { replacing: vscode.Range };
    await editor.insertSnippet(
      item.insertText as vscode.SnippetString,
      "replacing" in range ? range.replacing : range,
    );
    assert.strictEqual(document.getText().replaceAll("\r\n", "\n"), expected);
    await vscode.commands.executeCommand("workbench.action.revertAndCloseActiveEditor");
  }
}

/// Asciidoctor.js as the engine: the preview, the extensions and the templates of the workspace
/// once trusted, the exports, Antora.
async function asciidoctor(folder: string): Promise<void> {
  const settings = vscode.workspace.getConfiguration("asciidocrs");
  const { Global } = vscode.ConfigurationTarget;
  const trust = async (command: string) => {
    const done = vscode.commands.executeCommand(`asciidocrs.${command}`);
    await new Promise((resolve) => setTimeout(resolve, 500));
    await vscode.commands.executeCommand("workbench.action.quickOpenSelectNext");
    await vscode.commands.executeCommand("workbench.action.acceptSelectedQuickOpenItem");
    await done;
  };
  await settings.update("engine", "asciidoctor.js", Global);
  const written = ["engine.html", "engine.xml"].map((f) => path.join(folder, f));
  const component = path.join(folder, "antora-component");
  try {
    const document = await vscode.workspace.openTextDocument(path.join(folder, "engine.adoc"));
    await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
    await vscode.commands.executeCommand("asciidocrs.previewToSide");
    const name = "engine.adoc";
    await shows(name, `document.querySelector("h1")?.textContent === "Engine"`);
    // nothing of the workspace runs before the answer
    await shows(name, `document.body.textContent.includes("hello there")`);
    await shows(name, `!document.querySelector("hr.from-template")`);
    await trust("trustExtensions");
    await shows(name, `document.body.textContent.includes("HELLO THERE")`);
    await trust("trustTemplates");
    await shows(name, `!!document.querySelector("hr.from-template")`);
    await shows(name, `!!document.querySelector(".mermaid svg")`);
    await shows(name, `!!document.querySelector(".plantuml svg")`);
    await shows(name, `!!document.querySelector("pre code .hljs-keyword")`);
    await shows(name, `document.querySelectorAll("#preview-root mjx-container").length === 1`);
    // the lines: of the blocks and the items, not of what is included
    const lines = await inPreview<string[]>(
      name,
      `[...document.querySelectorAll("[data-line]")].map((e) => e.tagName + e.dataset.line)`,
    );
    const at = (text: string) => document.getText().split("\n").indexOf(text);
    for (const mark of [
      `DIV${at("First paragraph.")}`,
      `HR${at("'''")}`,
      `LI${at("* one")}`,
      `LI${at("* two")}`,
    ]) {
      assert.ok(lines!.includes(mark), `${mark}: ${lines}`);
    }
    const html = await inPreview<string>(name, "document.body.innerHTML");
    assert.ok(!html!.includes("asciidocrs-line"), "the mark of the items");
    await edit(document, "First paragraph.", "Changed paragraph.");
    await shows(name, `document.body.textContent.includes("Changed paragraph.")`);
    await vscode.commands.executeCommand("workbench.action.files.revert");
    if (process.env.SCREENSHOTS) {
      fs.writeFileSync(path.join(process.env.SCREENSHOTS, "engine.png"), await screenshot());
    }

    await vscode.window.showTextDocument(document, vscode.ViewColumn.One);
    assert.strictEqual(await vscode.commands.executeCommand("asciidocrs.exportHtml"), written[0]);
    assert.strictEqual(
      await vscode.commands.executeCommand("asciidocrs.exportDocbook"),
      written[1],
    );
    const page = fs.readFileSync(written[0], "utf8");
    assert.ok(page.includes("HELLO THERE") && page.includes("from-template"), page);
    assert.ok(page.includes("mermaid.render") || page.includes("mermaid"), "the script");
    assert.ok(!page.includes("data-line") && !page.includes("asciidocrs-line"), "no marks");
    const docbook = fs.readFileSync(written[1], "utf8");
    assert.ok(docbook.startsWith("<?xml") && docbook.includes("HELLO THERE"), docbook);

    // Antora: an include, an image and a reference by their resource ids
    const write = (file: string, text: string) => {
      fs.mkdirSync(path.dirname(path.join(component, file)), { recursive: true });
      fs.writeFileSync(path.join(component, file), text);
    };
    write("antora.yml", "name: c\nversion: ~\nasciidoc:\n  attributes:\n    given: yes-given\n");
    write("modules/ROOT/pages/index.adoc", "= Index\n\nHello.\n");
    write("modules/ROOT/images/box.svg", fs.readFileSync(path.join(folder, "images/box.svg"), "utf8"));
    write("modules/ROOT/partials/part.adoc", "// tag::a[]\nfrom the partial\n// end::a[]\nnot this\n");
    write(
      "modules/other/pages/page.adoc",
      "= Page\n\n{given}\n\ninclude::ROOT:partial$part.adoc[tag=a]\n\nimage::ROOT:box.svg[]\n\nSee xref:ROOT:index.adoc[].\n",
    );
    await vscode.commands.executeCommand("asciidocrs.enableAntoraSupport");
    const paged = await vscode.workspace.openTextDocument(
      path.join(component, "modules/other/pages/page.adoc"),
    );
    await vscode.window.showTextDocument(paged, vscode.ViewColumn.One);
    await vscode.commands.executeCommand("asciidocrs.clearCache");
    const page2 = "page.adoc";
    await shows(page2, `document.body.textContent.includes("yes-given")`);
    await shows(page2, `document.body.textContent.includes("from the partial")`);
    await shows(page2, `!document.body.textContent.includes("not this")`);
    await shows(page2, `document.querySelector("img").naturalWidth > 0`);
    await shows(page2, `document.querySelector("img").alt === "box"`);
    await shows(
      page2,
      `document.querySelector("a[href$='ROOT/pages/index.adoc']")?.textContent === "Index"`,
    );
  } finally {
    await vscode.commands.executeCommand("asciidocrs.disableAntoraSupport");
    await settings.update("engine", undefined, Global);
    written.forEach((file) => fs.rmSync(file, { force: true }));
    fs.rmSync(component, { recursive: true, force: true });
  }
  await vscode.window.tabGroups.close(previewTabs());
}
