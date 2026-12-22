// The test run inside VS Code for the Web (`npm run test:web`): the language server in its
// worker, with the files of the workspace, and the exports.

import * as vscode from "vscode";

function check(value: unknown, what: string): asserts value {
  if (!value) {
    throw new Error(`failed: ${what}`);
  }
}

async function until<T>(what: string, get: () => T | undefined | Promise<T | undefined>): Promise<T> {
  const end = Date.now() + 60000;
  while (Date.now() < end) {
    const value = await get();
    if (value !== undefined) {
      return value;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`timed out waiting for ${what}`);
}

const text = (bytes: Uint8Array) => new TextDecoder().decode(bytes);
const bytes = (value: string) => new TextEncoder().encode(value);

export async function run(): Promise<void> {
  const folder = vscode.workspace.workspaceFolders![0].uri;
  check(folder.scheme !== "file", `a virtual workspace: ${folder}`);
  const at = (...names: string[]) => vscode.Uri.joinPath(folder, ...names);
  const { fs } = vscode.workspace;

  // the diagnostics
  const sample = at("sample.adoc");
  const document = await vscode.workspace.openTextDocument(sample);
  await vscode.window.showTextDocument(document);
  const codes = await until("diagnostics", () => {
    const found = vscode.languages.getDiagnostics(sample);
    return found.length > 0 ? found.map((d) => String(d.code)).sort() : undefined;
  });
  check(codes.join() === "AD001,AD010,AD104", `diagnostics ${codes}`);

  // the formatter
  const edits = await vscode.commands.executeCommand<vscode.TextEdit[]>(
    "vscode.executeFormatDocumentProvider",
    sample,
    { tabSize: 2, insertSpaces: true },
  );
  check(edits?.length, "edits");

  // files the server reads: an include in a directory, that isn't there, then is, then changes
  await fs.createDirectory(at("web", "parts"));
  const main = at("web", "main.adoc");
  await fs.writeFile(main, bytes("= Main\n\ninclude::parts/one.adoc[]\n\nSee <<there>>.\n\nimage::a.svg[]\n"));
  await fs.writeFile(
    at("web", "a.svg"),
    bytes('<svg xmlns="http://www.w3.org/2000/svg" width="9" height="9"><path d="M0 0h9v9z"/></svg>'),
  );
  const opened = await vscode.workspace.openTextDocument(main);
  await vscode.window.showTextDocument(opened);
  const found = () => vscode.languages.getDiagnostics(main).map((d) => String(d.message));
  await until("a missing include", () =>
    found().some((m) => m.includes("one.adoc")) ? true : undefined,
  );
  await fs.writeFile(at("web", "parts", "one.adoc"), bytes("[#there]\n== Part one\n\nText.\n"));
  // (the worker hears of the new file a little later)
  await until("the include", async () => {
    await vscode.commands.executeCommand("asciidocrs.clearCache");
    return found().length === 0 ? true : undefined;
  }).catch((error) => {
    throw new Error(`${error.message}: ${found().join("; ")}`);
  });

  const symbols = await vscode.commands.executeCommand<vscode.DocumentSymbol[]>(
    "vscode.executeDocumentSymbolProvider",
    main,
  );
  check(symbols[0]?.name === "Main", "the outline");
  const [target] = await vscode.commands.executeCommand<(vscode.Location | vscode.LocationLink)[]>(
    "vscode.executeDefinitionProvider",
    main,
    new vscode.Position(2, 14),
  );
  const uri = "targetUri" in target ? target.targetUri : target.uri;
  check(uri.toString() === at("web", "parts", "one.adoc").toString(), `definition ${uri}`);
  const list = await vscode.commands.executeCommand<vscode.CompletionList>(
    "vscode.executeCompletionItemProvider",
    main,
    new vscode.Position(2, 9),
    ":",
  );
  check(
    list.items.some((i) => (typeof i.label === "string" ? i.label : i.label.label) === "parts/"),
    "completion of files",
  );

  // the exports, written in the workspace
  await vscode.workspace
    .getConfiguration("asciidocrs")
    .update("pdf.askOutputLocation", false, vscode.ConfigurationTarget.Global);
  const starts: Record<string, string> = { Html: "<!DOCTYPE", Pdf: "%PDF", Epub: "PK" };
  for (const [format, start] of Object.entries(starts)) {
    const path = await vscode.commands.executeCommand<string>(`asciidocrs.export${format}`, main);
    check(path, `export ${format}`);
    const written = await fs.readFile(folder.with({ path }));
    check(text(written.slice(0, 20)).startsWith(start), `${format} written`);
    if (format === "Html") {
      check(text(written).includes("Part one"), "the include in the HTML");
    }
  }

  // the preview: it opens (what it shows, the test on a computer looks into)
  await vscode.commands.executeCommand("asciidocrs.previewToSide", main);
  await until("the preview", () =>
    vscode.window.tabGroups.all.some((g) => g.tabs.some((t) => t.label.includes("main.adoc") && t.input instanceof vscode.TabInputWebview))
      ? true
      : undefined,
  );

  // the cheat sheet, a file of the extension: the server knows it too
  const cheatSheet = vscode.Uri.joinPath(
    vscode.extensions.getExtension("asciidocrs.asciidocrs")!.extensionUri,
    ...["media", "cheatsheet.adoc"],
  );
  await vscode.workspace.openTextDocument(cheatSheet);
  const own = await vscode.commands.executeCommand<vscode.DocumentSymbol[]>(
    "vscode.executeDocumentSymbolProvider",
    cheatSheet,
  );
  check(own?.length, "the cheat sheet");

  // a document nested too deep for the browser: the server starts again
  const deep = Array.from({ length: 3000 }, (_, k) => "=".repeat(4 + k)).join("\n");
  const nested = await vscode.workspace.openTextDocument({ language: "asciidoc", content: deep });
  await vscode.window.showTextDocument(nested);
  const again = await vscode.commands.executeCommand<vscode.DocumentSymbol[]>(
    "vscode.executeDocumentSymbolProvider",
    main,
  );
  check(again[0]?.name === "Main", "the server after a crash");
  console.log("web extension test passed");
}
