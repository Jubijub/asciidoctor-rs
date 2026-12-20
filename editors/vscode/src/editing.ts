// Editing helpers: toggling bold, italic and monospace; dropping and pasting images; exporting
// to HTML and PDF through the language server.

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient } from "vscode-languageclient/node";

const IMAGE = /\.(png|jpe?g|gif|svg|webp|bmp|avif)$/i;

/// Wraps each selection in a span's marks (`*`, `_`, `` ` ``), or removes them when it is
/// wrapped already; an empty selection takes the word under the cursor.
export async function toggleSpan(mark: string): Promise<void> {
  const editor = vscode.window.activeTextEditor;
  if (!editor) {
    return;
  }
  const document = editor.document;
  await editor.edit((edit) => {
    for (const selection of editor.selections) {
      let range: vscode.Range = selection;
      if (range.isEmpty) {
        range = document.getWordRangeAtPosition(range.start) ?? range;
      }
      const text = document.getText(range);
      // `*word*` selected, or `word` selected between marks
      const before = new vscode.Range(range.start.translate(0, -Math.min(mark.length, range.start.character)), range.start);
      const after = new vscode.Range(range.end, range.end.translate(0, mark.length));
      if (text.length >= 2 * mark.length && text.startsWith(mark) && text.endsWith(mark)) {
        edit.replace(range, text.slice(mark.length, text.length - mark.length));
      } else if (document.getText(before) === mark && document.getText(after) === mark) {
        edit.delete(after);
        edit.delete(before);
      } else {
        edit.replace(range, `${mark}${text}${mark}`);
      }
    }
  });
}

/// The path of a file relative to a document's folder, with `/` separators.
function relative(document: vscode.TextDocument, file: string): string {
  return path.relative(path.dirname(document.uri.fsPath), file).split(path.sep).join("/");
}

/// An image macro for a path: a block macro on a line of its own, else an inline one.
function imageMacro(document: vscode.TextDocument, position: vscode.Position, target: string): string {
  const alt = path.basename(target).replace(/\.[^.]+$/, "").replace(/[-_]/g, " ");
  const line = document.lineAt(position.line).text;
  return line.trim() === "" ? `image::${target}[${alt}]` : `image:${target}[${alt}]`;
}

/// Dropping image files inserts their macros (paths relative to the document).
export class ImageDrop implements vscode.DocumentDropEditProvider {
  async provideDocumentDropEdits(
    document: vscode.TextDocument,
    position: vscode.Position,
    data: vscode.DataTransfer,
  ): Promise<vscode.DocumentDropEdit | undefined> {
    const list = await data.get("text/uri-list")?.asString();
    if (!list || document.uri.scheme !== "file") {
      return undefined;
    }
    const files = list
      .split(/\r?\n/)
      .filter((l) => l && !l.startsWith("#"))
      .map((l) => vscode.Uri.parse(l))
      .filter((uri) => uri.scheme === "file" && IMAGE.test(uri.fsPath));
    if (files.length === 0) {
      return undefined;
    }
    const macros = files.map((uri) => imageMacro(document, position, relative(document, uri.fsPath)));
    return new vscode.DocumentDropEdit(macros.join("\n\n"));
  }
}

/// Pasting an image (a screenshot) saves it next to the document, in the folder of
/// `asciidoc-rs.pasteImage.folder`, and inserts its macro.
export class ImagePaste implements vscode.DocumentPasteEditProvider {
  static readonly kind = vscode.DocumentDropOrPasteEditKind.Empty.append("asciidoc", "image");

  async provideDocumentPasteEdits(
    document: vscode.TextDocument,
    ranges: readonly vscode.Range[],
    data: vscode.DataTransfer,
  ): Promise<vscode.DocumentPasteEdit[] | undefined> {
    if (document.uri.scheme !== "file") {
      return undefined;
    }
    for (const mime of ["image/png", "image/jpeg", "image/gif", "image/webp"]) {
      const file = data.get(mime)?.asFile();
      if (!file) {
        continue;
      }
      const bytes = await file.data();
      const folder = vscode.workspace
        .getConfiguration("asciidoc-rs")
        .get<string>("pasteImage.folder", "images");
      const dir = path.join(path.dirname(document.uri.fsPath), folder);
      const extension = mime.split("/")[1] === "jpeg" ? "jpg" : mime.split("/")[1];
      const stamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\..*/, "").replace("T", "-");
      const name = file.name && IMAGE.test(file.name) ? file.name : `pasted-${stamp}.${extension}`;
      const target = path.join(dir, name);
      await vscode.workspace.fs.createDirectory(vscode.Uri.file(dir));
      await vscode.workspace.fs.writeFile(vscode.Uri.file(target), bytes);
      const macro = imageMacro(document, ranges[0].start, relative(document, target));
      return [new vscode.DocumentPasteEdit(macro, "Insert the image", ImagePaste.kind)];
    }
    return undefined;
  }
}

/// Converts the active document to HTML or PDF next to its file, through the language
/// server, then offers to open the result.
export async function exportDocument(client: LanguageClient | undefined, format: string): Promise<void> {
  const editor = vscode.window.activeTextEditor;
  if (!client || !editor || editor.document.languageId !== "asciidoc") {
    return;
  }
  if (editor.document.isUntitled) {
    void vscode.window.showWarningMessage("Save the document before exporting it.");
    return;
  }
  await editor.document.save();
  try {
    const result = await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Notification, title: `Exporting to ${format.toUpperCase()}…` },
      () =>
        client.sendRequest<{ path: string }>("asciidoc/export", {
          textDocument: { uri: editor.document.uri.toString() },
          format,
        }),
    );
    const choice = await vscode.window.showInformationMessage(`Exported ${path.basename(result.path)}`, "Open");
    if (choice === "Open") {
      await vscode.env.openExternal(vscode.Uri.file(result.path));
    }
  } catch (error) {
    void vscode.window.showErrorMessage(`The export failed: ${String(error)}`);
  }
}
