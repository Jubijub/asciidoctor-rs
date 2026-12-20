// The test run inside VS Code: the server lints a document, and formats it.

import * as assert from "assert";
import * as path from "path";
import * as vscode from "vscode";

async function until<T>(what: string, get: () => T | undefined, ms = 20000): Promise<T> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const value = get();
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

  // the preview opens beside the editor
  await vscode.commands.executeCommand("asciidoc-rs.previewToSide");
  const previewTab = await until("the preview", () =>
    vscode.window.tabGroups.all
      .flatMap((group) => group.tabs)
      .find(
        (tab) =>
          tab.input instanceof vscode.TabInputWebview &&
          tab.input.viewType.includes("asciidoc-rs.preview"),
      ),
  );
  assert.strictEqual(previewTab.label, "Preview sample.adoc");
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
  await vscode.commands.executeCommand("asciidoc-rs.toggleBold");
  assert.strictEqual(scratch.lineAt(2).text, "== *One*");
  editor.selection = new vscode.Selection(2, 5, 2, 5);
  await vscode.commands.executeCommand("asciidoc-rs.toggleBold");
  assert.strictEqual(scratch.lineAt(2).text, "== One");
  await vscode.commands.executeCommand("workbench.action.revertAndCloseActiveEditor");
  console.log("extension test passed");
}
