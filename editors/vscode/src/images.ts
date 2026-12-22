// Dropping and pasting images: a macro for each, linking the file where it is or copying it
// with the images of the document (its `imagesdir`, or its Antora module's), which the
// language server knows.

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient, fileUri, isFile } from "./platform";

import { setting } from "./settings";

const IMAGE = /\.(png|jpe?g|jpe|gif|svg|webp|bmp|avif|ico|tiff?|tga)$/i;
const MIMES: Record<string, string> = {
  "image/png": "png",
  "image/jpeg": "jpg",
  "image/gif": "gif",
  "image/webp": "webp",
  "image/bmp": "bmp",
  "image/svg+xml": "svg",
};

/// The MIME types a paste is looked at for.
export const PASTED = [...Object.keys(MIMES), "text/uri-list"];
export const LINK = vscode.DocumentDropOrPasteEditKind.Empty.append("asciidoc", "image", "link");
export const COPY = vscode.DocumentDropOrPasteEditKind.Empty.append("asciidoc", "image", "copyInto");

/// Where the images of a document are, at a place of it.
interface Place {
  imagesdir: string;
  directory?: string;
  antora: boolean;
}

/// An image: a file, or the bytes of a screenshot.
type Source = { uri: vscode.Uri } | { name: string; data: Uint8Array };

interface Edit {
  title: string;
  kind: vscode.DocumentDropOrPasteEditKind;
  text: vscode.SnippetString;
  files?: vscode.WorkspaceEdit;
}

function within(file: string, directory: string): boolean {
  const relative = path.relative(directory, file);
  return !relative.startsWith("..") && !path.isAbsolute(relative);
}

const posix = (p: string) => encodeURI(p.split(path.sep).join("/"));

/// The target of an image where it is: from the directory of the images of the document, else
/// from the document; a URL as it is.
function target(document: vscode.TextDocument, image: vscode.Uri, place: Place): string {
  if (image.scheme !== document.uri.scheme) {
    return image.toString();
  }
  // `imagesdir` goes before every relative target
  const from = place.directory ?? path.dirname(document.uri.fsPath);
  return posix(path.relative(from, image.fsPath));
}

function macros(targets: string[]): vscode.SnippetString {
  const snippet = new vscode.SnippetString();
  // `appendText` escapes what a snippet would read in the names
  snippet.appendText(targets.map((t) => `image::${t}[]`).join("\n"));
  return snippet;
}

async function exists(uri: vscode.Uri): Promise<boolean> {
  return vscode.workspace.fs.stat(uri).then(
    () => true,
    () => false,
  );
}

/// A name free in a directory (`x.png`, `x-1.png`...), and not among those `taken`.
async function free(directory: string, name: string, taken: Set<string>): Promise<vscode.Uri> {
  const { name: stem, ext } = path.parse(name);
  for (let n = 0; ; n++) {
    const uri = fileUri(path.join(directory, n ? `${stem}-${n}${ext}` : name));
    if (!taken.has(uri.fsPath) && !(await exists(uri))) {
      taken.add(uri.fsPath);
      return uri;
    }
  }
}

export class Images implements vscode.DocumentDropEditProvider, vscode.DocumentPasteEditProvider {
  constructor(private readonly client: () => LanguageClient | undefined) {}

  private async edits(
    document: vscode.TextDocument,
    position: vscode.Position,
    sources: Source[],
    copy: boolean,
  ): Promise<Edit[]> {
    if (sources.length === 0) {
      return [];
    }
    const client = this.client();
    const place = (await client
      ?.sendRequest<Place | null>("asciidoc/images", {
        textDocument: { uri: client.code2ProtocolConverter.asUri(document.uri) },
        position: { line: position.line, character: position.character },
      })
      .catch(() => undefined)) ?? { imagesdir: "", antora: false };
    const files = sources.filter((s) => "uri" in s);
    const out: Edit[] = [];
    const directory = isFile(document.uri) ? place.directory : undefined;
    const outside = sources.some(
      (s) => !("uri" in s) || !directory || !within(s.uri.fsPath, directory),
    );
    if (copy && directory && outside && this.inProject(document, directory)) {
      const edit = new vscode.WorkspaceEdit();
      const targets: string[] = [];
      const taken = new Set<string>();
      try {
        for (const source of sources) {
          if ("uri" in source && within(source.uri.fsPath, directory)) {
            targets.push(target(document, source.uri, place));
            continue;
          }
          const name = "uri" in source ? path.basename(source.uri.fsPath) : source.name;
          const contents =
            "uri" in source ? await vscode.workspace.fs.readFile(source.uri) : source.data;
          const file = await free(directory, name, taken);
          edit.createFile(file, { contents, ignoreIfExists: false });
          targets.push(target(document, file, place));
        }
        out.push({
          title: vscode.l10n.t("Insert image and copy to workspace"),
          kind: COPY,
          text: macros(targets),
          files: edit,
        });
      } catch {
        // an image that can't be read: only the link is left
      }
    }
    if (files.length === sources.length) {
      const link = {
        title: vscode.l10n.t("Insert image link"),
        kind: LINK,
        text: macros(files.map((s) => target(document, s.uri, place))),
      };
      // an image of the project is linked first, one from elsewhere copied
      const near = files.every((s) => this.inProject(document, s.uri.fsPath) && !place.antora);
      out.splice(near ? 0 : out.length, 0, link);
    }
    return out;
  }

  private inProject(document: vscode.TextDocument, file: string): boolean {
    const folder = vscode.workspace.getWorkspaceFolder(document.uri)?.uri.fsPath;
    return within(file, folder ?? path.dirname(document.uri.fsPath));
  }

  private async listed(data: vscode.DataTransfer): Promise<Source[]> {
    const list = (await data.get("text/uri-list")?.asString()) ?? "";
    const uris = list
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l && !l.startsWith("#"))
      .map((l) => vscode.Uri.parse(l));
    // something else among them: not for us
    return uris.every((uri) => IMAGE.test(uri.path)) ? uris.map((uri) => ({ uri })) : [];
  }

  async provideDocumentDropEdits(
    document: vscode.TextDocument,
    position: vscode.Position,
    data: vscode.DataTransfer,
  ): Promise<vscode.DocumentDropEdit[] | undefined> {
    if (!setting<boolean>("editor.enableDrop", document.uri)) {
      return undefined;
    }
    const copy = setting<string>("editor.drop.copyIntoWorkspace", document.uri) !== "never";
    const edits = await this.edits(document, position, await this.listed(data), copy);
    return edits.map((e) => {
      const edit = new vscode.DocumentDropEdit(e.text, e.title, e.kind);
      edit.additionalEdit = e.files;
      return edit;
    });
  }

  async provideDocumentPasteEdits(
    document: vscode.TextDocument,
    ranges: readonly vscode.Range[],
    data: vscode.DataTransfer,
  ): Promise<vscode.DocumentPasteEdit[] | undefined> {
    if (!setting<boolean>("editor.paste.enabled", document.uri)) {
      return undefined;
    }
    let sources = await this.listed(data);
    if (sources.length === 0) {
      for (const [mime, extension] of Object.entries(MIMES)) {
        const file = data.get(mime)?.asFile();
        if (file) {
          const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "-");
          const name = file.name && IMAGE.test(file.name) ? file.name : `image-${stamp}.${extension}`;
          sources = [{ name, data: await file.data() }];
          break;
        }
      }
    }
    const copy = setting<string>("editor.paste.copyIntoWorkspace", document.uri) !== "never";
    const edits = await this.edits(document, ranges[0].start, sources, copy);
    return edits.map((e) => {
      const edit = new vscode.DocumentPasteEdit(e.text, e.title, e.kind);
      edit.additionalEdit = e.files;
      return edit;
    });
  }
}
