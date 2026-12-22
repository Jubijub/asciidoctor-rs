// What the preview may load and run: a level chosen for each workspace, as VS Code's Markdown
// preview has.

import * as vscode from "vscode";

export enum Level {
  Strict = 0,
  InsecureContent = 1,
  All = 2,
  InsecureLocalContent = 3,
}

export class Security {
  constructor(
    private readonly levels: vscode.Memento,
    private readonly workspace: vscode.Memento,
  ) {}

  private key(document: vscode.Uri): string {
    const folder =
      vscode.workspace.getWorkspaceFolder(document) ?? vscode.workspace.workspaceFolders?.[0];
    return `preview.security:${(folder?.uri ?? document).toString()}`;
  }

  level(document: vscode.Uri): Level {
    return this.levels.get<Level>(this.key(document), Level.Strict);
  }

  /// Whether the preview tells that it blocked something.
  get warns(): boolean {
    return !this.workspace.get<boolean>("preview.noSecurityWarning", false);
  }

  /// The policy of a page whose own scripts have a nonce; none at the last level.
  policy(document: vscode.Uri, source: string, nonce: string, kroki?: string): string {
    const level = this.level(document);
    if (level === Level.All) {
      return "";
    }
    const content = ["'self'", source, "https:", "data:"];
    if (level === Level.InsecureContent) {
      content.push("http:");
    } else if (level === Level.InsecureLocalContent) {
      content.push("http://localhost:*", "http://127.0.0.1:*");
    }
    const images = [...content];
    // the server comes from the document: only an origin goes in the policy
    if (kroki && URL.canParse(kroki)) {
      const { protocol, host, origin } = new URL(kroki);
      if (/^https?:$/.test(protocol) && /^[a-z0-9._-]+(:\d+)?$/i.test(host)) {
        images.push(origin);
      }
    }
    const rules: Record<string, string[]> = {
      "default-src": ["'none'"],
      "img-src": images,
      "object-src": images,
      "media-src": content,
      "frame-src": content,
      "font-src": [...content, "about:"],
      "style-src": [...content, "'unsafe-inline'"],
      // those of a document (its docinfo) in a trusted workspace; PlantUML has a WASM module
      "script-src": [
        source,
        `'nonce-${nonce}'`,
        "'wasm-unsafe-eval'",
        ...(vscode.workspace.isTrusted ? ["https:"] : []),
      ],
      // Mermaid and PlantUML fetch their modules, MathJax its fonts
      "connect-src": [source],
    };
    return Object.entries(rules)
      .map(([name, values]) => `${name} ${values.join(" ")}`)
      .join("; ");
  }

  /// Asks for the level; whether something changed.
  async select(document: vscode.Uri): Promise<boolean> {
    const now = this.level(document);
    const item = (level: Level, label: string, description: string) => ({
      label: (level === now ? "• " : "") + label,
      description,
      level: level as Level | undefined,
    });
    const choice = await vscode.window.showQuickPick(
      [
        item(
          Level.Strict,
          vscode.l10n.t("Strict"),
          vscode.l10n.t("Only load secure content."),
        ),
        item(
          Level.InsecureLocalContent,
          vscode.l10n.t("Allow insecure local content."),
          vscode.l10n.t("Allow content to be loaded over HTTP from localhost."),
        ),
        item(
          Level.InsecureContent,
          vscode.l10n.t("Allow insecure content."),
          vscode.l10n.t("Allow content to be loaded over HTTP."),
        ),
        item(
          Level.All,
          vscode.l10n.t("Disable"),
          vscode.l10n.t("Allow all content and script execution. Not recommended."),
        ),
        {
          label: this.warns
            ? vscode.l10n.t("Disable security warning in this workspace.")
            : vscode.l10n.t("Enable security warning in this workspace."),
          description: vscode.l10n.t(
            "Please note: This setting has no effect on the content security level.",
          ),
          level: undefined,
        },
      ],
      {
        placeHolder: vscode.l10n.t(
          "Select security settings for AsciiDoc preview in this workspace.",
        ),
      },
    );
    if (!choice) {
      return false;
    }
    if (choice.level === undefined) {
      await this.workspace.update("preview.noSecurityWarning", this.warns);
    } else {
      await this.levels.update(this.key(document), choice.level);
    }
    return true;
  }
}
