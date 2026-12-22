// The extension: it runs the language server (`asciidocrs-lsp`), which knows the documents,
// and gives VS Code what is its own: the previews, the exports, the images dropped and
// pasted, the marks toggled.

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient, LanguageClientOptions, ServerOptions } from "vscode-languageclient/node";

import { Asciidoctor } from "./asciidoctor";
import { Antora } from "./antora";
import { Format, exportDocument } from "./export";
import { toggleSpan } from "./format";
import { COPY, Images, LINK, PASTED } from "./images";
import { Previews } from "./preview";
import { Security } from "./security";
import { changes, conversion, expand, setting } from "./settings";
import { Trust } from "./trust";

const OFFICIAL = "asciidoctor.asciidoctor-vscode";

let client: LanguageClient | undefined;
let antora: Antora;
let previews: Previews;

/// The executable of the server: a relative path (one with a separator) starts from the first
/// workspace folder, a bare name is looked for on PATH.
function serverPath(): string {
  const command = expand(setting<string>("server.path") || "asciidocrs-lsp");
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  return folder && !path.isAbsolute(command) && /[\\/]/.test(command)
    ? path.resolve(folder, command)
    : command;
}

/// The settings the server uses.
function serverSettings(): object {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri;
  return {
    attributes: conversion(folder ?? vscode.Uri.file(path.sep)).attributes,
    diagnostics: setting<boolean>("debug.enableErrorDiagnostics", folder),
    antora: {
      enabled: antora.enabled,
      siteManifest: expand(setting<string>("antora.siteManifestPath", folder) ?? "") || undefined,
    },
  };
}

/// Starts the server; the cheat sheet, a file of the extension, isn't linted.
async function start(cheatSheet: vscode.Uri): Promise<void> {
  const command = serverPath();
  const options: ServerOptions = { run: { command }, debug: { command } };
  const clientOptions: LanguageClientOptions = {
    // not the old versions of a file, in a diff
    documentSelector: ["file", "untitled"].map((scheme) => ({ scheme, language: "asciidoc" })),
    initializationOptions: serverSettings(),
    middleware: {
      handleDiagnostics: (uri, diagnostics, next) =>
        next(uri, uri.path === cheatSheet.path ? [] : diagnostics),
    },
    synchronize: {
      // what the diagnostics and the references depend on
      fileEvents: [
        "**/{asciidoc,.asciidoc}.toml",
        "**/.asciidoctorconfig*",
        "**/antora.yml",
        "**/modules/**",
        "**/*.bib",
      ].map((files) => vscode.workspace.createFileSystemWatcher(files)),
    },
  };
  const starting = new LanguageClient("asciidocrs", "AsciiDoc (asciidocrs)", options, clientOptions);
  try {
    await starting.start();
    client = starting;
    previews.refresh();
  } catch (error) {
    void vscode.window.showErrorMessage(
      vscode.l10n.t(
        "Cannot start the AsciiDoc language server ({0}): {1}. Install it (cargo install --path crates/asciidocrs-lsp) or set asciidocrs.server.path.",
        command,
        String(error),
      ),
    );
  }
}

async function stop(): Promise<void> {
  const running = client;
  client = undefined;
  await running?.stop();
}

/// Tells the server the settings, and has the previews follow.
async function configure(): Promise<void> {
  await client?.sendNotification("workspace/didChangeConfiguration", {
    settings: serverSettings(),
  });
  previews.refresh();
}

/// The document a command is for: that of the menu it comes from (the explorer, a tab), else
/// that of the active editor, else that of the active preview.
function target(argument: unknown): vscode.Uri | undefined {
  if (argument instanceof vscode.Uri && argument.scheme !== "webview-panel") {
    return argument;
  }
  const editor = vscode.window.activeTextEditor;
  if (previews.document) {
    return previews.document;
  }
  return editor?.document.languageId === "asciidoc" ? editor.document.uri : undefined;
}

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const security = new Security(context.globalState, context.workspaceState);
  antora = new Antora(context.workspaceState, () => void configure());
  const trust = new Trust(context.workspaceState, () => previews.refresh());
  const asciidoctor = new Asciidoctor(trust, () => previews.refresh());
  previews = new Previews(() => client, context, security, asciidoctor);
  const cheatSheet = vscode.Uri.joinPath(context.extensionUri, "media", "cheatsheet.adoc");
  const images = new Images(() => client);
  const official = vscode.extensions.getExtension(OFFICIAL) !== undefined;

  /// A command, also under its name in the Asciidoctor extension if that one isn't there, for
  /// the keys and tasks that use it.
  const command = (name: string, alias: string | undefined, run: (argument?: unknown) => unknown) => {
    context.subscriptions.push(vscode.commands.registerCommand(`asciidocrs.${name}`, run));
    if (alias && !official) {
      context.subscriptions.push(vscode.commands.registerCommand(`asciidoc.${alias}`, run));
    }
  };
  const show = (column: vscode.ViewColumn, locked: boolean) => (argument?: unknown) => {
    const uri = target(argument);
    if (uri) {
      previews.show(uri, column, locked);
    }
  };
  const convert = (format: Format) => async (argument?: unknown) => {
    const uri = target(argument);
    if (uri) {
      return exportDocument(
        client,
        asciidoctor,
        await vscode.workspace.openTextDocument(uri),
        format,
      );
    }
  };

  command("preview", "showPreview", show(vscode.ViewColumn.Active, false));
  command("previewToSide", "showPreviewToSide", show(vscode.ViewColumn.Beside, false));
  command("lockedPreviewToSide", "showLockedPreviewToSide", show(vscode.ViewColumn.Beside, true));
  command("showSource", "showSource", () => previews.showSource());
  command("showCheatSheet", "showCheatSheet", () =>
    previews.show(cheatSheet, vscode.ViewColumn.Active, true),
  );
  command("showPreviewSecuritySelector", "showPreviewSecuritySelector", async () => {
    const uri = target(undefined) ?? vscode.workspace.workspaceFolders?.[0]?.uri;
    if (uri && (await security.select(uri))) {
      previews.refresh();
    }
  });
  command("trustExtensions", "showAsciidoctorExtensionsTrustModeSelector", () =>
    trust.select("lib"),
  );
  command("trustTemplates", "showAsciidoctorTemplatesTrustModeSelector", () =>
    trust.select("templates"),
  );
  command("preview.refresh", "preview.refresh", () => previews.refresh());
  command("preview.toggleLock", "preview.toggleLock", () => previews.toggleLock());
  // the server reads the files of an Antora site and the `asciidoc.toml` again
  command("clearCache", "clearCache", async () => {
    await client?.sendNotification("workspace/didChangeWatchedFiles", { changes: [] });
    previews.refresh();
  });
  command("exportHtml", "saveHTML", convert("html"));
  command("exportPdf", "exportAsPDF", convert("pdf"));
  command("exportDocbook", "saveDocbook", convert("docbook5"));
  command("exportEpub", "exportEpub", convert("epub"));
  command("enableAntoraSupport", "enableAntoraSupport", () => antora.enable(true));
  command("disableAntoraSupport", "disableAntoraSupport", () => antora.enable(false));
  command("toggleBold", "toggleBold", () => toggleSpan("*"));
  command("toggleItalic", "toggleItalic", () => toggleSpan("_"));
  command("toggleMonospace", "toggleMonospace", () => toggleSpan("`"));
  command("restartServer", undefined, async () => {
    await stop();
    await start(cheatSheet);
  });

  const selector = { language: "asciidoc" };
  context.subscriptions.push(
    previews,
    asciidoctor,
    vscode.languages.registerDocumentDropEditProvider(selector, images, {
      providedDropEditKinds: [LINK, COPY],
      dropMimeTypes: ["text/uri-list"],
    }),
    vscode.languages.registerDocumentPasteEditProvider(selector, images, {
      providedPasteEditKinds: [LINK, COPY],
      pasteMimeTypes: PASTED,
    }),
    vscode.window.onDidChangeActiveTextEditor((editor) => {
      if (editor) {
        void antora.offer(editor.document);
      }
    }),
    vscode.workspace.onDidChangeConfiguration(async (event) => {
      if (changes(event, "server.path")) {
        await stop();
        await start(cheatSheet);
      } else if (
        ["preview.asciidoctorAttributes", "debug", "antora", "extensions"].some((name) =>
          changes(event, name),
        )
      ) {
        await configure();
      }
    }),
  );
  await start(cheatSheet);
  if (vscode.window.activeTextEditor) {
    void antora.offer(vscode.window.activeTextEditor.document);
  }
}

export async function deactivate(): Promise<void> {
  await stop();
}

