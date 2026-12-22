// The previews: the HTML the language server gives for a document (`asciidoc/render`), in
// webviews. One without a lock follows the active AsciiDoc editor; a locked one stays on its
// document. `page.ts` makes the page of a webview, `media/preview.js` runs in it.

import * as path from "path";
import * as vscode from "vscode";

import { Asciidoctor, usesAsciidoctor } from "./asciidoctor";
import { Page, Rendered, contributed, page } from "./page";
import { LanguageClient, fileUri } from "./platform";
import { Security } from "./security";
import { Attributes, changes, conversion, expand, folderOf, previewStyle, setting } from "./settings";

export const VIEW = "asciidocrs.preview";

const isAsciidoc = (document: vscode.TextDocument) => document.languageId === "asciidoc";
const same = (a: vscode.Uri, b: vscode.Uri) => a.toString() === b.toString();

/// Whether the preview of a document scrolls with its editor.
const follows = (document: vscode.Uri) =>
  setting<boolean>("preview.scrollPreviewWithEditor", document);

/// What the previews share.
interface Shared {
  client: () => LanguageClient | undefined;
  extension: vscode.Uri;
  security: Security;
  asciidoctor: Asciidoctor;
  rendered: (result: Rendered) => void;
  /// The top lines of the documents, where their editors or previews were last.
  lines: Map<string, number>;
}

/// The state a webview keeps, to restore it when VS Code restarts.
interface State {
  source?: string;
  locked?: boolean;
  line?: number;
}

type Message =
  | { type: "revealLine"; line: number; atBottom?: boolean }
  | { type: "didScroll"; line: number }
  | { type: "openLine"; line: number }
  | { type: "clickLink"; href: string }
  | { type: "security" }
  | { type: "styleErrors"; styles: string[] };

/// The HTML of a document, from the engine of the settings.
function rendering(
  shared: Shared,
  client: LanguageClient,
  document: vscode.TextDocument,
  attributes: Attributes,
): Promise<Rendered> {
  const { uri } = document;
  if (usesAsciidoctor(uri)) {
    const vendor = vscode.Uri.joinPath(shared.extension, "media", "vendor");
    const languages = vscode.Uri.joinPath(vendor, "highlightjs", "languages").fsPath;
    return shared.asciidoctor.render(client, document, attributes, languages);
  }
  return client.sendRequest<Rendered>("asciidoc/render", {
    textDocument: { uri: client.code2ProtocolConverter.asUri(uri) },
    ...conversion(uri),
    attributes,
    stylesheet: false,
  });
}

class Preview {
  private readonly subscriptions: vscode.Disposable[] = [];
  private timer: ReturnType<typeof setTimeout> | undefined;
  private lastRender = 0;
  private rendering = false;
  private again = false;
  /// The last page given to the webview; none when the next one has to replace it.
  private page: Page | undefined;
  /// Whether updates were sent since: a webview made again shows the page without them.
  private updated = false;
  /// Whether a render waits for the preview to be visible.
  private waiting = false;
  /// Until when the scrolling of the editor comes from the preview.
  private quietUntil = 0;
  private fragment: string | undefined;
  disposed = false;

  constructor(
    readonly panel: vscode.WebviewPanel,
    public resource: vscode.Uri,
    public locked: boolean,
    private readonly shared: Shared,
  ) {
    const icon = (name: string) => vscode.Uri.joinPath(shared.extension, "media", name);
    panel.iconPath = { light: icon("preview-light.svg"), dark: icon("preview-dark.svg") };
    this.retitle();
    this.subscriptions.push(
      panel.webview.onDidReceiveMessage((message: Message & { source: string }) => {
        // one of the document shown before
        if (message.source === this.resource.toString()) {
          void this.received(message);
        }
      }),
      panel.onDidChangeViewState(() => {
        if (!panel.visible) {
          return;
        }
        if (this.updated && !panel.options.retainContextWhenHidden) {
          this.refresh();
        } else if (this.waiting) {
          this.render();
        }
      }),
    );
  }

  private retitle(): void {
    const name = path.basename(this.resource.path);
    this.panel.title = this.locked
      ? vscode.l10n.t("[Preview] {0}", name)
      : vscode.l10n.t("Preview {0}", name);
  }

  shows(document: vscode.Uri): boolean {
    return same(document, this.resource);
  }

  toggleLock(): void {
    this.locked = !this.locked;
    this.retitle();
    // the page keeps the lock in its state
    this.refresh();
  }

  /// Shows another document, at a fragment of it.
  open(resource: vscode.Uri, fragment?: string): void {
    this.fragment = fragment;
    if (!this.shows(resource)) {
      this.resource = resource;
      this.retitle();
      this.refresh();
    } else if (fragment) {
      this.refresh();
    }
  }

  /// Renders again, the whole page.
  refresh(): void {
    this.page = undefined;
    this.render();
  }

  /// Renders after an edit: at once after a pause, else once the interval of the settings is
  /// over.
  edited(): void {
    const interval = setting<number>("preview.refreshInterval", this.resource);
    if (interval > 0 && !this.timer) {
      const wait = Math.max(0, this.lastRender + interval - Date.now());
      this.timer = setTimeout(() => this.render(), wait);
    }
  }

  /// Renders now, or after the render under way, or when the preview is visible.
  render(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    if (this.disposed) {
      return;
    }
    if (!this.panel.visible) {
      this.waiting = true;
      return;
    }
    if (this.rendering) {
      this.again = true;
      return;
    }
    this.waiting = false;
    this.rendering = true;
    void this.update().finally(() => {
      this.rendering = false;
      this.lastRender = Date.now();
      if (this.again) {
        this.again = false;
        this.render();
      }
    });
  }

  private async update(): Promise<void> {
    const client = this.shared.client();
    const resource = this.resource;
    if (!client) {
      return;
    }
    const whole = this.page === undefined;
    let next: Page;
    try {
      const document = await vscode.workspace.openTextDocument(resource);
      const given = conversion(resource);
      const style = previewStyle(resource, false);
      const dark = [vscode.ColorThemeKind.Dark, vscode.ColorThemeKind.HighContrast].includes(
        vscode.window.activeColorTheme.kind,
      );
      const attributes = { ...given.attributes };
      if (!Object.keys(attributes).some((name) => /^!?relfilesuffix[@!]*$/.test(name))) {
        attributes["relfilesuffix@"] = ".adoc";
      }
      attributes["vscode-theme"] = dark ? "dark" : "light";
      // these stylesheets have the colours of the editor
      if (dark && (style === "vscode" || style === "github")) {
        attributes["shiki-theme@"] ??= "github-dark";
        attributes["highlightjs-theme@"] ??= "github-dark";
      }
      const result = await rendering(this.shared, client, document, attributes);
      if (this.disposed || !this.shows(resource)) {
        return;
      }
      this.panel.webview.options = this.options();
      next = page(result, {
        webview: this.panel.webview,
        extension: this.shared.extension,
        document,
        security: this.shared.security,
        style: previewStyle(resource, result.antora),
        state: {
          source: resource.toString(),
          locked: this.locked,
          line: this.shared.lines.get(resource.toString()),
          fragment: this.fragment,
        },
      });
      this.shared.rendered(result);
    } catch (error) {
      if (this.disposed || !this.shows(resource)) {
        return;
      }
      if (!whole) {
        // the last version stays
        console.error("AsciiDoc preview", error);
        return;
      }
      const message = vscode.l10n.t("The preview could not be rendered: {0}", String(error));
      const escaped = message.replace(/&/g, "&amp;").replace(/</g, "&lt;");
      this.panel.webview.html = `<!DOCTYPE html><html><body><p>${escaped}</p></body></html>`;
      return;
    }
    const last = this.fragment ? undefined : this.page;
    this.fragment = undefined;
    if (last && !next.scripted && last.shell === next.shell) {
      void this.panel.webview.postMessage({
        type: "update",
        source: resource.toString(),
        html: next.body,
        lineCount: next.lineCount,
      });
      this.updated = true;
    } else {
      this.panel.webview.html = next.html;
      this.updated = false;
    }
    this.page = next;
  }

  options(): vscode.WebviewOptions {
    return webviewOptions(this.resource, this.shared.extension);
  }

  private async received(message: Message): Promise<void> {
    switch (message.type) {
      case "didScroll":
        this.shared.lines.set(this.resource.toString(), message.line);
        break;
      case "revealLine":
        this.shared.lines.set(this.resource.toString(), message.line);
        this.quietUntil = Date.now() + 250;
        for (const editor of this.editors()) {
          const line = Math.min(Math.floor(message.line), editor.document.lineCount - 1);
          const text = editor.document.lineAt(line).text;
          const at = Math.floor((message.line - line) * text.length);
          editor.revealRange(
            new vscode.Range(line, at, line + 1, 0),
            message.atBottom
              ? vscode.TextEditorRevealType.Default
              : vscode.TextEditorRevealType.AtTop,
          );
        }
        break;
      case "openLine":
        await openAt(this.resource, message.line, this.editors()[0]?.viewColumn);
        break;
      case "clickLink":
        await this.follow(message.href);
        break;
      case "security":
        await vscode.commands.executeCommand("asciidocrs.showPreviewSecuritySelector");
        break;
      case "styleErrors":
        void vscode.window.showWarningMessage(
          vscode.l10n.t("Could not load the styles of the preview: {0}", message.styles.join(", ")),
        );
        break;
    }
  }

  private editors(): vscode.TextEditor[] {
    return vscode.window.visibleTextEditors.filter((e) => this.shows(e.document.uri));
  }

  /// Opens the file a link leads to: an AsciiDoc one in the preview, unless the settings say
  /// otherwise.
  private async follow(href: string): Promise<void> {
    const [target, fragment] = href.split("#").map(decode);
    const local = target.startsWith("file://") ? vscode.Uri.parse(target).fsPath : target;
    const file = path.resolve(path.dirname(this.resource.fsPath), local);
    const inPreview =
      setting<string>("preview.openLinksToAsciidocFiles", this.resource) === "inPreview";
    for (const candidate of path.extname(file) ? [file] : [file, `${file}.adoc`]) {
      const uri = this.resource.with({ path: fileUri(candidate).path });
      const document = await vscode.workspace.openTextDocument(uri).then(
        (d) => d,
        () => undefined,
      );
      if (document && isAsciidoc(document)) {
        if (inPreview) {
          this.open(uri, fragment);
        } else {
          await openAt(uri, await this.lineOf(uri, fragment));
        }
        return;
      }
    }
    await vscode.commands.executeCommand("vscode.open", fileUri(file));
  }

  /// The line of a fragment: that of the block with this ID in the HTML of the document, or
  /// `L12`.
  private async lineOf(uri: vscode.Uri, fragment?: string): Promise<number> {
    if (!fragment) {
      return 0;
    }
    const client = this.shared.client();
    const document = await vscode.workspace.openTextDocument(uri);
    const result =
      client &&
      (await rendering(this.shared, client, document, conversion(uri).attributes).catch(
        () => undefined,
      ));
    const at = result?.html.indexOf(` id="${fragment}"`) ?? -1;
    if (result && at >= 0) {
      const tagEnd = result.html.indexOf(">", at);
      const lines = [...result.html.slice(0, tagEnd).matchAll(/ data-line="(\d+)"/g)];
      return Number(lines.at(-1)?.[1] ?? 0);
    }
    return Math.max(0, Number(/^L(\d+)$/i.exec(fragment)?.[1] ?? 1) - 1);
  }

  /// The editor of the document scrolled.
  scrolled(line: number): void {
    if (Date.now() > this.quietUntil && follows(this.resource)) {
      this.post({ type: "scroll", line });
    }
  }

  selected(line: number): void {
    this.post({ type: "select", line });
  }

  private post(message: object): void {
    if (!this.disposed) {
      void this.panel.webview.postMessage({ ...message, source: this.resource.toString() });
    }
  }

  dispose(): void {
    this.disposed = true;
    clearTimeout(this.timer);
    this.subscriptions.forEach((s) => s.dispose());
  }
}

function decode(text: string): string {
  try {
    return decodeURIComponent(text);
  } catch {
    return text;
  }
}

async function openAt(uri: vscode.Uri, line: number, column?: vscode.ViewColumn): Promise<void> {
  const document = await vscode.workspace.openTextDocument(uri);
  const editor = await vscode.window.showTextDocument(document, { viewColumn: column });
  const at = Math.max(0, Math.min(Math.floor(line), document.lineCount - 1));
  const range = new vscode.Range(at, 0, at, 0);
  editor.selection = new vscode.Selection(range.start, range.start);
  editor.revealRange(range, vscode.TextEditorRevealType.InCenterIfOutsideViewport);
}

/// Scripts run, and the page loads the files of the extension, of the workspace, of the
/// document's folder, and the stylesheets of the settings.
function webviewOptions(resource: vscode.Uri, extension: vscode.Uri): vscode.WebviewOptions {
  const roots = [vscode.Uri.joinPath(extension, "media"), ...contributed().roots];
  roots.push(...(vscode.workspace.workspaceFolders ?? []).map((f) => f.uri));
  roots.push(vscode.Uri.joinPath(resource, ".."));
  const styles = [
    setting<string>("preview.style", resource),
    ...(setting<string[]>("preview.additionalStyles", resource) ?? []),
  ];
  for (const style of styles) {
    if (style && !/^(https?|file):/i.test(style)) {
      const file = path.resolve(folderOf(resource), expand(style, resource));
      roots.push(fileUri(path.dirname(file)));
    }
  }
  return { enableScripts: true, localResourceRoots: roots };
}

export class Previews implements vscode.Disposable, vscode.WebviewPanelSerializer {
  private readonly all: Preview[] = [];
  private active: Preview | undefined;
  private readonly subscriptions: vscode.Disposable[] = [];
  private readonly shared: Shared;

  constructor(
    client: () => LanguageClient | undefined,
    context: vscode.ExtensionContext,
    readonly security: Security,
    asciidoctor: Asciidoctor,
  ) {
    const hint = new KrokiHint(context.globalState);
    this.shared = {
      client,
      extension: context.extensionUri,
      security,
      asciidoctor,
      rendered: (result) => hint.offer(result),
      lines: new Map(),
    };
    this.subscriptions.push(
      vscode.window.registerWebviewPanelSerializer(VIEW, this),
      vscode.workspace.onDidChangeTextDocument((event) => {
        if (event.contentChanges.length > 0) {
          this.of(event.document.uri).forEach((p) => p.edited());
        }
      }),
      // a save also changes what other documents include
      vscode.workspace.onDidSaveTextDocument(() => this.all.forEach((p) => p.render())),
      vscode.window.onDidChangeActiveTextEditor((editor) => {
        if (editor && isAsciidoc(editor.document)) {
          this.all.filter((p) => !p.locked).forEach((p) => p.open(editor.document.uri));
        }
      }),
      vscode.window.onDidChangeTextEditorVisibleRanges(({ textEditor, visibleRanges }) => {
        if (isAsciidoc(textEditor.document) && visibleRanges.length > 0) {
          const line = topLine(textEditor);
          if (follows(textEditor.document.uri)) {
            this.shared.lines.set(textEditor.document.uri.toString(), line);
          }
          this.of(textEditor.document.uri).forEach((p) => p.scrolled(line));
        }
      }),
      vscode.window.onDidChangeTextEditorSelection(({ textEditor, selections }) => {
        this.of(textEditor.document.uri).forEach((p) => p.selected(selections[0].active.line));
      }),
      vscode.window.onDidChangeActiveColorTheme(() => this.refresh()),
      vscode.workspace.onDidChangeConfiguration((event) => {
        const editor = ["editor.scrollBeyondLastLine", "editor.wordWrap"];
        if (
          ["engine", "preview", "extensions", "useWorkspaceRootAsBaseDirectory"].some((name) =>
            changes(event, name),
          ) ||
          editor.some((name) => event.affectsConfiguration(name))
        ) {
          this.refresh();
        }
      }),
      vscode.workspace.onDidGrantWorkspaceTrust(() => this.refresh()),
    );
  }

  private of(document: vscode.Uri): Preview[] {
    return this.all.filter((p) => p.shows(document));
  }

  /// The document of the active preview.
  get document(): vscode.Uri | undefined {
    return this.active?.resource;
  }

  /// Shows the preview of a document in a column: the one there already, if it fits.
  show(resource: vscode.Uri, column: vscode.ViewColumn, locked: boolean): void {
    const editor = vscode.window.visibleTextEditors.find((e) => same(e.document.uri, resource));
    if (editor && follows(resource)) {
      this.shared.lines.set(resource.toString(), topLine(editor));
    }
    // beside the active editor: any other column will do
    const now = vscode.window.tabGroups.activeTabGroup.viewColumn;
    const there = this.all.find(
      (p) =>
        p.locked === locked &&
        (!locked || p.shows(resource)) &&
        (column === vscode.ViewColumn.Beside
          ? p.panel.viewColumn !== now
          : p.panel.viewColumn === now),
    );
    if (there) {
      there.panel.reveal(undefined, column === vscode.ViewColumn.Beside);
      there.open(resource);
      return;
    }
    const panel = vscode.window.createWebviewPanel(
      VIEW,
      "",
      { viewColumn: column, preserveFocus: column === vscode.ViewColumn.Beside },
      {
        enableFindWidget: true,
        retainContextWhenHidden: setting<boolean>("preview.preservePreviewWhenHidden", resource),
        ...webviewOptions(resource, this.shared.extension),
      },
    );
    this.add(new Preview(panel, resource, locked, this.shared));
  }

  /// A preview of the last session.
  async deserializeWebviewPanel(panel: vscode.WebviewPanel, state?: State): Promise<void> {
    if (!state?.source) {
      panel.dispose();
      return;
    }
    if (typeof state.line === "number") {
      this.shared.lines.set(state.source, state.line);
    }
    const resource = vscode.Uri.parse(state.source);
    this.add(new Preview(panel, resource, state.locked === true, this.shared));
  }

  private add(preview: Preview): void {
    this.all.push(preview);
    const { panel } = preview;
    panel.onDidDispose(() => {
      preview.dispose();
      this.all.splice(this.all.indexOf(preview), 1);
      if (this.active === preview) {
        this.focus(undefined);
      }
    });
    panel.onDidChangeViewState(() => {
      if (panel.active) {
        this.focus(preview);
      } else if (this.active === preview) {
        this.focus(undefined);
      }
    });
    if (panel.active) {
      this.focus(preview);
    }
    preview.render();
  }

  private focus(preview: Preview | undefined): void {
    this.active = preview;
    void vscode.commands.executeCommand("setContext", "asciidocrs.previewFocus", !!preview);
  }

  /// The language server started, or changed what it knows.
  refresh(): void {
    this.all.forEach((p) => p.refresh());
  }

  toggleLock(): void {
    this.active?.toggleLock();
  }

  async showSource(): Promise<void> {
    const preview = this.active;
    if (!preview) {
      return;
    }
    const uri = preview.resource;
    const editor = vscode.window.visibleTextEditors.find((e) => same(e.document.uri, uri));
    if (editor) {
      await vscode.window.showTextDocument(editor.document, { viewColumn: editor.viewColumn });
    } else {
      await openAt(uri, this.shared.lines.get(uri.toString()) ?? 0);
    }
  }

  dispose(): void {
    this.subscriptions.forEach((s) => s.dispose());
    [...this.all].forEach((p) => p.panel.dispose());
  }
}

/// The line at the top of an editor, and how far in it (a wrapped one).
function topLine(editor: vscode.TextEditor): number {
  const start = editor.visibleRanges[0]?.start;
  if (!start) {
    return 0;
  }
  const { text } = editor.document.lineAt(start.line);
  return start.line + (text.length ? start.character / (text.length + 1) : 0);
}

/// Tells, once ever, that Kroki can draw the diagrams of a document. It sends them to a
/// server: only the user turns it on.
class KrokiHint {
  private static readonly KEY = "krokiHintShown";
  private shown = false;

  constructor(private readonly state: vscode.Memento) {}

  offer(result: Rendered): void {
    if (!result.needsKroki || this.shown || this.state.get(KrokiHint.KEY)) {
      return;
    }
    this.shown = true;
    void this.state.update(KrokiHint.KEY, true);
    const enable = vscode.l10n.t("Enable Kroki");
    const message = vscode.l10n.t(
      "This document contains diagrams that Kroki, a server, can render in the preview. Kroki is currently disabled.",
    );
    void vscode.window.showInformationMessage(message, enable).then(async (answer) => {
      if (answer === enable) {
        // the previews follow the settings
        await vscode.workspace
          .getConfiguration("asciidocrs")
          .update("extensions.enableKroki", true, vscode.ConfigurationTarget.Global);
      }
    });
  }
}
