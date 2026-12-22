// Exports: HTML, DocBook, EPUB and PDF through the language server, or HTML and DocBook through
// Asciidoctor.js if it is the engine; PDF also with the engines of the
// Asciidoctor extension (asciidoctor-pdf, wkhtmltopdf), if the settings choose one.

import { spawn } from "child_process";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";

import { Asciidoctor, usesAsciidoctor } from "./asciidoctor";
import { LanguageClient, fileUri, isFile, isWeb } from "./platform";
import { conversion, expand, folderOf, setting } from "./settings";

export type Format = "html" | "docbook5" | "epub" | "pdf";

const NAMES: Record<Format, string> = {
  html: "HTML",
  docbook5: "DocBook 5",
  epub: "EPUB 3",
  pdf: "PDF",
};

/// Where the PDF of a document goes, from the settings.
export function pdfPath(document: vscode.Uri): string {
  const template = setting<string>("pdf.outputPath", document)?.trim();
  if (template) {
    return path.resolve(folderOf(document), expand(template, document));
  }
  const directory = setting<string>("pdf.outputDirectory", document)?.trim();
  const own = path.dirname(document.fsPath);
  const to = directory ? path.resolve(folderOf(document), expand(directory, document)) : own;
  return path.join(to, `${path.parse(document.fsPath).name}.pdf`);
}

/// Runs a command, without a shell. VS Code started from the Dock doesn't have the PATH of a
/// terminal: the usual directories are added to it.
function run(command: string, args: string[], cwd: string): Promise<void> {
  const more = process.platform === "win32" ? [] : ["/opt/homebrew/bin", "/usr/local/bin"];
  const env = { ...process.env, PATH: [process.env.PATH, ...more].join(path.delimiter) };
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { cwd, env, stdio: ["ignore", "ignore", "pipe"] });
    let errors = "";
    child.stderr.on("data", (data) => (errors += data));
    child.on("error", reject);
    child.on("close", (code) =>
      code === 0 ? resolve() : reject(new Error(errors.trim() || `${command}: ${code}`)),
    );
  });
}

/// Converts a document to a file, then offers to open it. The path written.
export async function exportDocument(
  client: LanguageClient | undefined,
  asciidoctor: Asciidoctor,
  document: vscode.TextDocument,
  format: Format,
): Promise<string | undefined> {
  if (!client) {
    return undefined;
  }
  if (!isFile(document.uri)) {
    void vscode.window.showWarningMessage(
      vscode.l10n.t("Save the document before exporting it."),
    );
    return undefined;
  }
  let output: string | undefined;
  if (format === "pdf") {
    output = pdfPath(document.uri);
    if (setting<boolean>("pdf.askOutputLocation", document.uri)) {
      const chosen = await vscode.window.showSaveDialog({
        defaultUri: fileUri(output),
        filters: { PDF: ["pdf"] },
      });
      if (!chosen) {
        return undefined;
      }
      output = chosen.fsPath;
    }
  }
  const title = vscode.l10n.t("Exporting to {0}…", NAMES[format]);
  try {
    const written = await vscode.window.withProgress(
      { location: vscode.ProgressLocation.Window, title },
      () => convert(client, asciidoctor, document, format, output),
    );
    const open = vscode.l10n.t("Open File");
    const done = vscode.l10n.t("Exported {0}", path.basename(written));
    void vscode.window.showInformationMessage(done, open).then((choice) => {
      if (choice === open) {
        const file = fileUri(written);
        void (isWeb
          ? vscode.commands.executeCommand("vscode.open", file)
          : vscode.env.openExternal(file));
      }
    });
    return written;
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    void vscode.window.showErrorMessage(vscode.l10n.t("The export failed: {0}", message));
    return undefined;
  }
}

async function convert(
  client: LanguageClient,
  asciidoctor: Asciidoctor,
  document: vscode.TextDocument,
  format: Format,
  output: string | undefined,
): Promise<string> {
  const uri = document.uri;
  const given = conversion(uri);
  const request = async (to: Format, out?: string, more = {}) => {
    if ((to === "html" || to === "docbook5") && usesAsciidoctor(uri)) {
      const attributes = { ...given.attributes, ...more };
      return asciidoctor.export(client, document, to, out, attributes);
    }
    const result = await client.sendRequest<{ path: string }>("asciidoc/export", {
      textDocument: { uri: client.code2ProtocolConverter.asUri(uri) },
      format: to,
      output: out,
      ...given,
      attributes: { ...given.attributes, ...more },
    });
    return result.path;
  };
  const engine = format === "pdf" && !isWeb ? setting<string>("pdf.engine", uri) : "asciidocrs";
  const command = (name: string, fallback: string) =>
    expand(setting<string>(name, uri) ?? "", uri) || fallback;
  if (output && engine === "asciidoctor-pdf") {
    await fs.promises.mkdir(path.dirname(output), { recursive: true });
    // it reads the file, not the editor
    await document.save();
    const attributes = Object.entries(given.attributes)
      .filter(([name]) => !name.startsWith("source-highlighter"))
      .flatMap(([name, value]) => [
        "-a",
        value === null || value === false ? `${name}!` : `${name}=${value === true ? "" : value}`,
      ]);
    await run(
      command("pdf.asciidoctorPdfCommandPath", "asciidoctor-pdf"),
      [
        "-q",
        ...(given.baseDir ? ["-B", given.baseDir] : []),
        "-o",
        output,
        ...attributes,
        ...(setting<string[]>("pdf.asciidoctorPdfCommandArgs", uri) ?? []),
        uri.fsPath,
      ],
      folderOf(uri),
    );
    return output;
  }
  if (output && engine === "wkhtmltopdf") {
    await fs.promises.mkdir(path.dirname(output), { recursive: true });
    const scratch = await fs.promises.mkdtemp(path.join(os.tmpdir(), "asciidocrs-"));
    try {
      const html = await request("html", path.join(scratch, "document.html"), { "data-uri@": "" });
      await run(
        command("pdf.wkhtmltopdfCommandPath", "wkhtmltopdf"),
        [
          "--enable-local-file-access",
          "--encoding",
          "utf-8",
          "--javascript-delay",
          "1000",
          ...(setting<string[]>("pdf.wkhtmltopdfCommandArgs", uri) ?? []),
          html,
          output,
        ],
        folderOf(uri),
      );
    } finally {
      await fs.promises.rm(scratch, { recursive: true, force: true });
    }
    return output;
  }
  return request(format, output);
}
