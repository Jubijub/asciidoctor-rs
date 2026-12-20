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
  console.log("extension test passed");
}
