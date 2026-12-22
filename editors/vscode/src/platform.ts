// What depends on where the extension runs: here a computer, with Node.js, where the language
// server is a program. `web/platform.ts` takes its place in a browser.

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient, LanguageClientOptions } from "vscode-languageclient/node";

import { expand, setting } from "./settings";

export { LanguageClient, LanguageClientOptions };

export const isWeb = false;

/// The executable of the server: a relative path (one with a separator) starts from the first
/// workspace folder, a bare name is looked for on PATH.
function serverPath(): string {
  const command = expand(setting<string>("server.path") || "asciidocrs-lsp");
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  return folder && !path.isAbsolute(command) && /[\\/]/.test(command)
    ? path.resolve(folder, command)
    : command;
}

/// Starts the language server.
export async function startServer(
  _context: vscode.ExtensionContext,
  options: LanguageClientOptions,
): Promise<LanguageClient> {
  const command = serverPath();
  const run = { run: { command }, debug: { command } };
  const client = new LanguageClient("asciidocrs", "AsciiDoc (asciidocrs)", run, options);
  try {
    await client.start();
  } catch (error) {
    const message = vscode.l10n.t(
      "Cannot start the AsciiDoc language server ({0}): {1}. Install it (cargo install --path crates/asciidocrs-lsp) or set asciidocrs.server.path.",
      command,
      String(error),
    );
    throw new Error(message);
  }
  return client;
}

/// The schemes of the documents the server handles; not the old versions of a file, in a diff.
export const schemes = (): string[] => ["file", "untitled"];

/// The address of a file the server names.
export const fileUri = (file: string): vscode.Uri => vscode.Uri.file(file);

/// Whether a document is a file the server can read, and write next to.
export const isFile = (document: vscode.Uri): boolean => document.scheme === "file";
