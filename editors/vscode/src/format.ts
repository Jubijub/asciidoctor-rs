// Toggling bold, italic and monospace.

import * as vscode from "vscode";

const isWord = (c: string) => /\w/.test(c);

/// The edit that wraps a selection (or the word under the cursor) in marks, or unwraps it.
/// Marks touching a word are doubled (`fo**ob**ar`), as constrained ones wouldn't count there;
/// blanks at the ends of the selection stay outside of them.
function toggle(
  document: vscode.TextDocument,
  selection: vscode.Selection,
  mark: string,
): { range: vscode.Range; text: string } {
  const range: vscode.Range = selection.isEmpty
    ? (document.getWordRangeAtPosition(selection.active) ?? selection)
    : selection;
  const text = document.getText(range);
  const before = document.lineAt(range.start.line).text.slice(0, range.start.character);
  const after = document.lineAt(range.end.line).text.slice(range.end.character);
  for (const marks of [mark + mark, mark]) {
    const n = marks.length;
    if (text.length >= 2 * n && text.startsWith(marks) && text.endsWith(marks)) {
      return { range, text: text.slice(n, text.length - n) };
    }
  }
  for (const marks of [mark + mark, mark]) {
    if (before.endsWith(marks) && after.startsWith(marks)) {
      const n = marks.length;
      return {
        range: new vscode.Range(range.start.translate(0, -n), range.end.translate(0, n)),
        text,
      };
    }
  }
  const core = text.trim();
  const start = text.length - text.trimStart().length;
  const lead = text.slice(0, start);
  const trail = text.slice(start + core.length);
  const touches = isWord((before + lead).slice(-1)) || isWord((trail + after).slice(0, 1));
  const marks = touches ? mark + mark : mark;
  return { range, text: `${lead}${marks}${core}${marks}${trail}` };
}

export async function toggleSpan(mark: string): Promise<void> {
  const editor = vscode.window.activeTextEditor;
  if (!editor || editor.document.languageId !== "asciidoc") {
    return;
  }
  const { document, selection } = editor;
  const alone = editor.selections.length === 1 && selection.isEmpty;
  const empty = alone && !document.getWordRangeAtPosition(selection.active);
  await editor.edit((edit) => {
    for (const each of editor.selections) {
      const { range, text } = toggle(document, each, mark);
      edit.replace(range, text);
    }
  });
  if (empty) {
    // an empty pair of marks: the cursor goes between them, or stays if they were removed
    const line = document.lineAt(selection.active.line).text;
    const at = selection.active.character;
    const n = line.slice(at).startsWith(mark + mark + mark + mark) ? 2 : 1;
    if (line.slice(at).startsWith(mark + mark)) {
      const inside = selection.active.translate(0, n);
      editor.selection = new vscode.Selection(inside, inside);
    }
  }
}
