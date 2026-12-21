// The VS Code client of `asciidocrs-lsp`: it starts the server for AsciiDoc documents (files
// and unsaved ones) and restarts it on demand or when its path changes.

import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
} from "vscode-languageclient/node";

import { ImageDrop, ImagePaste, exportDocument, toggleSpan } from "./editing";
import { Preview } from "./preview";

let client: LanguageClient | undefined;

import * as path from "path";

// The server's executable: `${workspaceFolder}` expanded, a relative path (one with a
// separator) taken from the first workspace folder, a bare name looked for on PATH.
function serverPath(): string {
  let command = vscode.workspace
    .getConfiguration("asciidocrs")
    .get<string>("server.path", "asciidocrs-lsp");
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  if (folder) {
    command = command.replace(/\$\{workspaceFolder\}/g, folder);
    if (!path.isAbsolute(command) && /[\\/]/.test(command)) {
      command = path.resolve(folder, command);
    }
  }
  return command;
}

async function start(context: vscode.ExtensionContext): Promise<void> {
  const command = serverPath();
  const serverOptions: ServerOptions = {
    run: { command },
    debug: { command },
  };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: "file", language: "asciidoc" },
      { scheme: "untitled", language: "asciidoc" },
    ],
    synchronize: {
      // a change of the configuration lints the open documents again (on their next save)
      fileEvents: vscode.workspace.createFileSystemWatcher("**/{asciidoc,.asciidoc}.toml"),
    },
  };
  client = new LanguageClient(
    "asciidocrs",
    "AsciiDoc (asciidocrs)",
    serverOptions,
    clientOptions,
  );
  try {
    await client.start();
  } catch (error) {
    client = undefined;
    void vscode.window.showErrorMessage(
      `Cannot start the AsciiDoc language server (${command}): ${error}. ` +
        "Install it (cargo install --path crates/asciidocrs-lsp) or set asciidocrs.server.path.",
    );
  }
}

async function stop(): Promise<void> {
  if (client) {
    await client.stop();
    client = undefined;
  }
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const preview = new Preview(() => client);
  const showPreview = (beside: boolean) => {
    const editor = vscode.window.activeTextEditor;
    if (editor && editor.document.languageId === "asciidoc") {
      preview.show(editor.document, beside);
    }
  };
  context.subscriptions.push(
    preview,
    vscode.commands.registerCommand("asciidocrs.preview", () => showPreview(false)),
    vscode.commands.registerCommand("asciidocrs.previewToSide", () => showPreview(true)),
    vscode.commands.registerCommand("asciidocrs.lockedPreviewToSide", () => {
      const editor = vscode.window.activeTextEditor;
      if (editor && editor.document.languageId === "asciidoc") {
        preview.show(editor.document, true, true);
      }
    }),
    vscode.commands.registerCommand("asciidocrs.exportHtml", () => exportDocument(client, "html")),
    vscode.commands.registerCommand("asciidocrs.exportPdf", () => exportDocument(client, "pdf")),
    vscode.commands.registerCommand("asciidocrs.toggleBold", () => toggleSpan("*")),
    vscode.commands.registerCommand("asciidocrs.toggleItalic", () => toggleSpan("_")),
    vscode.commands.registerCommand("asciidocrs.toggleMonospace", () => toggleSpan("`")),
    vscode.languages.registerDocumentDropEditProvider({ language: "asciidoc" }, new ImageDrop()),
    vscode.languages.registerDocumentPasteEditProvider({ language: "asciidoc" }, new ImagePaste(), {
      providedPasteEditKinds: [ImagePaste.kind],
      pasteMimeTypes: ["image/png", "image/jpeg", "image/gif", "image/webp"],
    }),
    vscode.commands.registerCommand("asciidocrs.restartServer", async () => {
      await stop();
      await start(context);
    }),
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (event.affectsConfiguration("asciidocrs.server.path")) {
        await stop();
        await start(context);
      }
    }),
  );
  await start(context);
}

export async function deactivate(): Promise<void> {
  await stop();
}
