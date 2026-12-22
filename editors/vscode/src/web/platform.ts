// The extension in a browser (VS Code for the Web): the language server is WebAssembly in a web
// worker (`worker.ts`), which sees the files of the workspace, wherever they are (a repository
// on GitHub, a folder opened in the browser), as those of a computer: `/path` is the file with
// this path in the file system of the workspace.

import * as vscode from "vscode";
import { LanguageClient, LanguageClientOptions } from "vscode-languageclient/browser";

import type { Loaded } from "./files";
import type { Reply, Request, Start } from "./worker";

export { LanguageClient, LanguageClientOptions };

export const isWeb = true;

/// Where the files are: the first folder of the workspace, else the active document.
function origin(): vscode.Uri | undefined {
  const folder = vscode.workspace.workspaceFolders?.[0]?.uri;
  const document = vscode.window.activeTextEditor?.document.uri;
  return folder ?? (document?.scheme === "untitled" ? undefined : document);
}

export const fileUri = (file: string): vscode.Uri =>
  origin()?.with({ path: file, query: "", fragment: "" }) ?? vscode.Uri.file(file);

export function isFile(document: vscode.Uri): boolean {
  const at = origin();
  return at !== undefined && document.scheme === at.scheme && document.authority === at.authority;
}

export const schemes = (): string[] => {
  const folders = vscode.workspace.workspaceFolders ?? [];
  const own = folders.map((folder) => folder.uri.scheme);
  return [...new Set([...own, origin()?.scheme ?? "file", "untitled"])];
};

/// The largest file loaded.
const LIMIT = 20 * 1024 * 1024;

async function load(path: string): Promise<Loaded> {
  const uri = fileUri(path);
  const { type, size } = await vscode.workspace.fs.stat(uri);
  if (type & vscode.FileType.Directory) {
    const names = await vscode.workspace.fs.readDirectory(uri);
    return { names: names.map(([name, kind]) => [name, (kind & vscode.FileType.Directory) !== 0]) };
  }
  return size > LIMIT ? {} : { data: await vscode.workspace.fs.readFile(uri) };
}

export async function startServer(
  context: vscode.ExtensionContext,
  options: LanguageClientOptions,
): Promise<LanguageClient> {
  const file = (...names: string[]) => vscode.Uri.joinPath(context.extensionUri, "out", ...names);
  const worker = new Worker(file("web", "worker.js").toString(true));
  const { port1: port, port2 } = new MessageChannel();
  port.onmessage = async ({ data }: MessageEvent<Request>) => {
    let reply: Reply;
    try {
      if ("load" in data) {
        reply = { id: data.id, loaded: await load(data.load) };
      } else {
        await vscode.workspace.fs.writeFile(fileUri(data.write), data.data);
        reply = { id: data.id };
      }
    } catch (error) {
      reply = { id: data.id, error: String(error) };
    }
    port.postMessage(reply);
  };
  const tell = (reply: Reply) => port.postMessage(reply);
  const watcher = vscode.workspace.createFileSystemWatcher("**/*");
  const changed = (uri: vscode.Uri) => tell({ change: uri.path });
  watcher.onDidCreate(changed);
  watcher.onDidChange(changed);
  watcher.onDidDelete(changed);
  const folders = vscode.workspace.onDidChangeWorkspaceFolders(({ added }) =>
    added.forEach((folder) => tell({ root: folder.uri.path })),
  );
  const roots = (vscode.workspace.workspaceFolders ?? []).map((folder) => folder.uri.path);
  const alone = origin();
  if (roots.length === 0 && alone) {
    roots.push(alone.path.slice(0, alone.path.lastIndexOf("/")) || "/");
  }
  const server = await vscode.workspace.fs.readFile(file("web", "asciidocrs-lsp.wasm"));
  const start: Start = { server, roots, port: port2 };
  worker.postMessage(start, [port2]);

  const client = new LanguageClient(
    "asciidocrs",
    "AsciiDoc (asciidocrs)",
    {
      ...options,
      uriConverters: {
        code2Protocol: (uri) =>
          isFile(uri) ? uri.with({ scheme: "file", authority: "" }).toString() : uri.toString(),
        protocol2Code: (value) => {
          const uri = vscode.Uri.parse(value);
          return uri.scheme === "file" ? fileUri(uri.path) : uri;
        },
      },
    },
    worker,
  );
  client.onDidChangeState(({ newState }) => {
    // stopped
    if (newState === 1) {
      watcher.dispose();
      folders.dispose();
      port.close();
    }
  });
  await client.start();
  return client;
}
