// The preview: the HTML asciidoctor-rs gives for the document (through the language server's
// `asciidoc/render`), in a webview that follows the active AsciiDoc editor (unless locked),
// updates as the document changes, and scrolls with the editor both ways (the blocks carry
// their source line, `data-line`).

import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient } from "vscode-languageclient/node";

/// The script of the preview: keeps the scroll position across updates, scrolls to the
/// targets of `#` links (which the `<base>` would resolve elsewhere), has the extension open
/// other links, scrolls to a source line when the editor scrolls, tells the editor the line
/// at the top when the preview scrolls, and opens the editor at a line on a double click.
const SCRIPT = `
(function () {
  const vscode = acquireVsCodeApi();
  const state = vscode.getState() || {};
  let quietUntil = 0;
  function blocks() {
    return Array.from(document.querySelectorAll("[data-line]")).map((element) => ({
      element,
      line: Number(element.getAttribute("data-line")),
      top: element.getBoundingClientRect().top + window.scrollY,
    })).sort((a, b) => a.line - b.line);
  }
  function scrollToLine(line) {
    const all = blocks();
    if (!all.length) return;
    let before = all[0], after = null;
    for (const block of all) {
      if (block.line <= line) before = block; else { after = block; break; }
    }
    let y = before.top;
    if (after && after.line > before.line) {
      y += (after.top - before.top) * (line - before.line) / (after.line - before.line);
    }
    quietUntil = Date.now() + 300;
    window.scrollTo(0, Math.max(0, y - 8));
  }
  function lineAt(y) {
    const all = blocks();
    let found = null;
    for (const block of all) {
      if (block.top <= y + 2) found = block; else break;
    }
    return found ? found.line : 0;
  }
  window.addEventListener("load", () => {
    if (typeof state.scrollY === "number") window.scrollTo(0, state.scrollY);
    else if (typeof state.line === "number") scrollToLine(state.line);
  });
  window.addEventListener("message", (event) => {
    const message = event.data;
    if (message && message.type === "scroll") {
      state.line = message.line;
      scrollToLine(message.line);
    }
  });
  let pending = false;
  window.addEventListener("scroll", () => {
    if (pending) return;
    pending = true;
    requestAnimationFrame(() => {
      pending = false;
      state.scrollY = window.scrollY;
      vscode.setState(state);
      if (Date.now() > quietUntil) {
        vscode.postMessage({ type: "revealLine", line: lineAt(window.scrollY) });
      }
    });
  });
  document.addEventListener("dblclick", (event) => {
    const element = event.target.closest && event.target.closest("[data-line]");
    if (element) vscode.postMessage({ type: "openLine", line: Number(element.getAttribute("data-line")) });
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
      vscode.postMessage({ type: "open", href });
    }
  });
})();
`;

/// The colours of the editor's theme for the preview (`asciidoc-rs.preview.useEditorStyle`).
const EDITOR_STYLE = `
body, #content, #header, #footnotes, #footer { background: var(--vscode-editor-background) !important; color: var(--vscode-editor-foreground) !important; }
#footer { border-top: 1px solid var(--vscode-panel-border); }
h1, h2, h3, h4, h5, h6, #toctitle, .sidebarblock > .content > .title, .title { color: var(--vscode-textLink-foreground) !important; }
a, a:visited { color: var(--vscode-textLink-foreground) !important; }
p, li, dd, dt, td, th, blockquote, .paragraph, .ulist, .olist { color: var(--vscode-editor-foreground) !important; }
pre, code, .literalblock pre, .listingblock pre, .listingblock > .content > pre:not(.highlight) { background: var(--vscode-textCodeBlock-background) !important; color: var(--vscode-editor-foreground) !important; }
.sidebarblock, .exampleblock > .content, table.tableblock, th.tableblock, td.tableblock { background: transparent !important; border-color: var(--vscode-panel-border) !important; }
.admonitionblock td.content { border-color: var(--vscode-panel-border) !important; }
kbd { background: var(--vscode-keybindingLabel-background) !important; color: var(--vscode-keybindingLabel-foreground) !important; border-color: var(--vscode-keybindingLabel-border) !important; }
`;

export class Preview implements vscode.Disposable {
  private panel: vscode.WebviewPanel | undefined;
  private document: vscode.TextDocument | undefined;
  private locked = false;
  private timer: NodeJS.Timeout | undefined;
  /// Until when the editor's scrolling comes from the preview (not sent back).
  private editorQuietUntil = 0;
  private readonly subscriptions: vscode.Disposable[] = [];

  constructor(private readonly client: () => LanguageClient | undefined) {
    this.subscriptions.push(
      vscode.workspace.onDidChangeTextDocument((event) => {
        if (event.document === this.document) {
          this.schedule();
        }
      }),
      vscode.window.onDidChangeActiveTextEditor((editor) => {
        if (
          this.panel &&
          !this.locked &&
          editor &&
          editor.document.languageId === "asciidoc" &&
          editor.document !== this.document
        ) {
          this.document = editor.document;
          this.schedule(0);
        }
      }),
      vscode.window.onDidChangeTextEditorVisibleRanges((event) => {
        if (
          this.panel &&
          event.textEditor.document === this.document &&
          Date.now() > this.editorQuietUntil &&
          setting<boolean>("preview.scrollPreviewWithEditor", true) &&
          event.visibleRanges.length > 0
        ) {
          void this.panel.webview.postMessage({
            type: "scroll",
            line: event.visibleRanges[0].start.line,
          });
        }
      }),
      vscode.workspace.onDidChangeConfiguration((event) => {
        if (event.affectsConfiguration("asciidoc-rs.preview")) {
          this.schedule(0);
        }
      }),
    );
  }

  /// Shows the preview of a document, in the editor's column or beside it; a locked one
  /// stays on that document.
  show(document: vscode.TextDocument, beside: boolean, locked = false): void {
    this.document = document;
    this.locked = locked;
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
          retainContextWhenHidden: true,
          localResourceRoots: this.roots(),
        },
      );
      this.panel.onDidDispose(() => {
        this.panel = undefined;
      });
      this.panel.webview.onDidReceiveMessage((message) => void this.received(message));
    }
    this.schedule(0);
  }

  private async received(message: { type: string; href?: string; line?: number }): Promise<void> {
    if (message.type === "open" && message.href) {
      await vscode.env.openExternal(vscode.Uri.parse(message.href));
      return;
    }
    if (!this.document || typeof message.line !== "number") {
      return;
    }
    const line = Math.min(message.line, this.document.lineCount - 1);
    const range = new vscode.Range(line, 0, line, 0);
    if (message.type === "revealLine" && setting<boolean>("preview.scrollEditorWithPreview", true)) {
      const editor = vscode.window.visibleTextEditors.find((e) => e.document === this.document);
      if (editor) {
        this.editorQuietUntil = Date.now() + 300;
        editor.revealRange(range, vscode.TextEditorRevealType.AtTop);
      }
    } else if (message.type === "openLine") {
      const editor = await vscode.window.showTextDocument(this.document, {
        viewColumn: vscode.window.visibleTextEditors.find((e) => e.document === this.document)
          ?.viewColumn,
      });
      editor.selection = new vscode.Selection(range.start, range.start);
      editor.revealRange(range, vscode.TextEditorRevealType.InCenter);
    }
  }

  private title(): string {
    const name = this.document ? path.basename(this.document.fileName) : "AsciiDoc";
    return `${this.locked ? "[Locked] " : ""}Preview ${name}`;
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
  /// (images), the style settings, the script.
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
    let styles = "";
    if (setting<boolean>("preview.useEditorStyle", false)) {
      styles += `<style>${EDITOR_STYLE}</style>`;
    }
    for (const sheet of setting<string[]>("preview.styles", [])) {
      styles += `<link rel="stylesheet" href="${this.stylesheet(sheet, document, webview)}">`;
    }
    const head =
      `<meta http-equiv="Content-Security-Policy" content="${policy}">${base}` +
      `<script>${SCRIPT}</script>`;
    const withHead = html.includes("<head>")
      ? html.replace("<head>", `<head>\n${head}`)
      : `<!DOCTYPE html><html><head>${head}</head><body>${html}</body></html>`;
    // the style settings after the document's own stylesheet
    return styles ? withHead.replace("</head>", `${styles}\n</head>`) : withHead;
  }

  /// A stylesheet of the settings: a URL, or a path (relative to the workspace folder).
  private stylesheet(sheet: string, document: vscode.TextDocument, webview: vscode.Webview): string {
    if (/^https?:\/\//.test(sheet)) {
      return sheet;
    }
    const folder =
      vscode.workspace.getWorkspaceFolder(document.uri)?.uri.fsPath ??
      path.dirname(document.uri.fsPath);
    return webview.asWebviewUri(vscode.Uri.file(path.resolve(folder, sheet))).toString();
  }

  dispose(): void {
    this.panel?.dispose();
    for (const subscription of this.subscriptions) {
      subscription.dispose();
    }
  }
}

function setting<T>(name: string, fallback: T): T {
  return vscode.workspace.getConfiguration("asciidoc-rs").get<T>(name, fallback);
}
