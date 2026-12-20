// The preview: the HTML asciidoctor-rs gives for the document (through the language server's
// `asciidoc/render`), in a webview that follows the active AsciiDoc editor and updates as
// the document changes.

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient } from "vscode-languageclient/node";

/// The script of the preview: keeps the scroll position across updates, scrolls to the
/// targets of `#` links (which the `<base>` would resolve elsewhere), and has the extension
/// open other links.
const SCRIPT = `
(function () {
  const vscode = acquireVsCodeApi();
  const state = vscode.getState();
  if (state && typeof state.scrollY === "number") {
    window.addEventListener("load", () => window.scrollTo(0, state.scrollY));
  }
  let pending = false;
  window.addEventListener("scroll", () => {
    if (!pending) {
      pending = true;
      requestAnimationFrame(() => {
        vscode.setState({ scrollY: window.scrollY });
        pending = false;
      });
    }
  });
  document.addEventListener("click", (event) => {
    const link = event.target.closest && event.target.closest("a[href]");
    if (!link) return;
    const href = link.getAttribute("href");
    if (href.startsWith("#")) {
      event.preventDefault();
      const target = document.getElementById(decodeURIComponent(href.slice(1)));
      if (target) target.scrollIntoView();
    } else if (/^[a-z][a-z0-9+.-]*:/i.test(href)) {
      event.preventDefault();
      vscode.postMessage({ open: href });
    }
  });
})();
`;

export class Preview implements vscode.Disposable {
  private panel: vscode.WebviewPanel | undefined;
  private document: vscode.TextDocument | undefined;
  private timer: NodeJS.Timeout | undefined;
  private readonly subscriptions: vscode.Disposable[] = [];

  constructor(private readonly client: () => LanguageClient | undefined) {
    this.subscriptions.push(
      vscode.workspace.onDidChangeTextDocument((event) => {
        if (event.document === this.document) {
          this.schedule();
        }
      }),
      vscode.window.onDidChangeActiveTextEditor((editor) => {
        if (this.panel && editor && editor.document.languageId === "asciidoc") {
          this.document = editor.document;
          this.schedule(0);
        }
      }),
    );
  }

  /// Shows the preview of a document, in the editor's column or beside it.
  show(document: vscode.TextDocument, beside: boolean): void {
    this.document = document;
    const column = beside ? vscode.ViewColumn.Beside : vscode.ViewColumn.Active;
    if (this.panel) {
      this.panel.reveal(column, true);
    } else {
      this.panel = vscode.window.createWebviewPanel(
        "asciidoc-rs.preview",
        this.title(),
        { viewColumn: column, preserveFocus: true },
        {
          enableScripts: true,
          enableFindWidget: true,
          localResourceRoots: this.roots(),
        },
      );
      this.panel.onDidDispose(() => {
        this.panel = undefined;
      });
      this.panel.webview.onDidReceiveMessage((message) => {
        if (typeof message.open === "string") {
          void vscode.env.openExternal(vscode.Uri.parse(message.open));
        }
      });
    }
    this.schedule(0);
  }

  private title(): string {
    const name = this.document ? path.basename(this.document.fileName) : "AsciiDoc";
    return `Preview ${name}`;
  }

  /// The folders the preview may load files from: the workspace's and the document's.
  private roots(): vscode.Uri[] {
    const roots = (vscode.workspace.workspaceFolders ?? []).map((f) => f.uri);
    if (this.document && this.document.uri.scheme === "file") {
      roots.push(vscode.Uri.file(path.dirname(this.document.uri.fsPath)));
    }
    return roots;
  }

  private schedule(delay = 250): void {
    if (this.timer) {
      clearTimeout(this.timer);
    }
    this.timer = setTimeout(() => void this.update(), delay);
  }

  private async update(): Promise<void> {
    const client = this.client();
    if (!this.panel || !this.document || !client) {
      return;
    }
    const document = this.document;
    let html: string;
    try {
      const result = await client.sendRequest<{ html: string }>("asciidoc/render", {
        textDocument: { uri: document.uri.toString() },
      });
      html = result.html;
    } catch (error) {
      html = `<p>The preview could not be rendered: ${String(error)}</p>`;
    }
    if (document !== this.document || !this.panel) {
      return;
    }
    this.panel.title = this.title();
    this.panel.webview.html = this.decorate(html, document);
  }

  /// The HTML with what the webview needs: a security policy, a base for relative paths
  /// (images), the script.
  private decorate(html: string, document: vscode.TextDocument): string {
    const webview = this.panel!.webview;
    const source = webview.cspSource;
    const policy =
      `default-src 'none'; img-src ${source} https: http: data:; media-src ${source} https:; ` +
      `style-src ${source} 'unsafe-inline' https:; font-src ${source} https: data:; ` +
      `script-src ${source} 'unsafe-inline' https:; frame-src https:; connect-src https:;`;
    let base = "";
    if (document.uri.scheme === "file") {
      const dir = webview.asWebviewUri(vscode.Uri.file(path.dirname(document.uri.fsPath)));
      base = `<base href="${dir.toString()}/">`;
    }
    const head =
      `<meta http-equiv="Content-Security-Policy" content="${policy}">${base}` +
      `<script>${SCRIPT}</script>`;
    return html.includes("<head>")
      ? html.replace("<head>", `<head>\n${head}`)
      : `<!DOCTYPE html><html><head>${head}</head><body>${html}</body></html>`;
  }

  dispose(): void {
    this.panel?.dispose();
    for (const subscription of this.subscriptions) {
      subscription.dispose();
    }
  }
}
