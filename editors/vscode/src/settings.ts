// The settings (`asciidocrs.*`). One that isn't set falls back to the same setting of the
// Asciidoctor extension (`asciidoc.*`) if that one is, so that its users keep theirs.

import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

/// What a user set in a section, the most specific first. In a workspace that isn't trusted,
/// VS Code restricts the settings the manifest names, but only ours: of the other extension's,
/// only the user's own are read there.
function explicit<T>(section: string, name: string, scope?: vscode.Uri): T | undefined {
  const found = vscode.workspace.getConfiguration(section, scope ?? null).inspect<T>(name);
  if (!found) {
    return undefined;
  }
  if (section === "asciidoc" && !vscode.workspace.isTrusted) {
    return found.globalValue;
  }
  return found.workspaceFolderValue ?? found.workspaceValue ?? found.globalValue;
}

/// The value of a setting for a resource.
export function setting<T>(name: string, scope?: vscode.Uri): T {
  const ours = vscode.workspace.getConfiguration("asciidocrs", scope ?? null).get<T>(name) as T;
  if (explicit("asciidocrs", name, scope) !== undefined) {
    return ours;
  }
  return explicit<T>("asciidoc", name, scope) ?? ours;
}

/// Whether a change of the configuration may change a setting.
export function changes(event: vscode.ConfigurationChangeEvent, name: string): boolean {
  return (
    event.affectsConfiguration(`asciidocrs.${name}`) ||
    event.affectsConfiguration(`asciidoc.${name}`)
  );
}

export type Style = "vscode" | "asciidoctor" | "antora" | "github";
const STYLES = ["vscode", "asciidoctor", "antora", "github"];

/// The stylesheet of the preview: that of the settings, else Antora's for its documents, else
/// the editor's colours (unless the Asciidoctor extension's old setting says otherwise).
export function previewStyle(scope: vscode.Uri, antora: boolean): Style {
  const style = setting<string>("preview.defaultStyle", scope);
  if (STYLES.includes(style)) {
    return style as Style;
  }
  if (antora) {
    return "antora";
  }
  return explicit("asciidoc", "preview.useEditorStyle", scope) === false ? "asciidoctor" : "vscode";
}

/// Replaces VS Code's variables (`${workspaceFolder}`, `${file}`, `${env:X}`...) in a setting,
/// and `${relativeFileDirnameFlat}` (the relative directory with `-` for `/`); one without a
/// value stays as written.
export function expand(value: string, document?: vscode.Uri): string {
  const folders = vscode.workspace.workspaceFolders ?? [];
  const own = document && vscode.workspace.getWorkspaceFolder(document)?.uri.fsPath;
  const file = document?.scheme === "file" ? document.fsPath : undefined;
  const folder = own ?? folders[0]?.uri.fsPath ?? (file && path.dirname(file));
  const relative = file && folder ? path.relative(folder, file) : undefined;
  const named = (name?: string) =>
    name === undefined ? folder : folders.find((f) => f.name === name)?.uri.fsPath;
  return value.replace(/\$\{([^}:]+)(?::([^}]*))?\}/g, (whole, name: string, argument?: string) => {
    const values: Record<string, () => string | undefined> = {
      workspaceFolder: () => named(argument),
      workspaceRoot: () => named(argument),
      workspaceFolderBasename: () => {
        const found = named(argument);
        return found && path.basename(found);
      },
      userHome: () => os.homedir(),
      pathSeparator: () => path.sep,
      "/": () => path.sep,
      env: () => (argument === undefined ? undefined : (process.env[argument] ?? "")),
      file: () => file,
      fileDirname: () => file && path.dirname(file),
      fileBasename: () => file && path.basename(file),
      fileBasenameNoExtension: () => file && path.parse(file).name,
      fileExtname: () => file && path.extname(file),
      relativeFile: () => relative,
      relativeFileDirname: () => relative && path.dirname(relative),
      relativeFileDirnameFlat: () => relative && path.dirname(relative).replace(/[\\/]+/g, "-"),
    };
    return values[name]?.() ?? whole;
  });
}

/// The folder a document's relative settings start from: its workspace folder, else its own.
export function folderOf(document: vscode.Uri): string {
  return (
    vscode.workspace.getWorkspaceFolder(document)?.uri.fsPath ?? path.dirname(document.fsPath)
  );
}

export type Attributes = Record<string, unknown>;

/// What a conversion takes from the settings: the attributes, the base directory, Kroki.
export function conversion(document: vscode.Uri): {
  attributes: Attributes;
  baseDir?: string;
  kroki: boolean;
} {
  const given = setting<Attributes>("preview.asciidoctorAttributes", document) ?? {};
  const attributes: Attributes = { env: "vscode", "env-vscode": "" };
  const has = (name: string) => name in given || `${name}@` in given;
  // code is highlighted, unless the document or the settings choose
  if (!has("source-highlighter")) {
    attributes["source-highlighter@"] = "shiki";
  }
  const server = setting<string>("extensions.kroki.serverUrl", document)?.trim();
  if (server && !has("kroki-server-url")) {
    attributes["kroki-server-url@"] = server;
  }
  for (const [name, value] of Object.entries(given)) {
    attributes[name] = typeof value === "string" ? expand(value, document) : value;
  }
  const root = vscode.workspace.getWorkspaceFolder(document)?.uri.fsPath;
  return {
    attributes,
    baseDir: setting<boolean>("useWorkspaceRootAsBaseDirectory", document) ? root : undefined,
    kroki: setting<boolean>("extensions.enableKroki", document),
  };
}
