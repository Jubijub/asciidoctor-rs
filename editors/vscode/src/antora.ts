// Whether Antora's documents are read as such, a choice kept for the workspace.

import * as path from "path";
import * as vscode from "vscode";

import { fileUri, isFile } from "./platform";
import { setting } from "./settings";

const KEY = "antoraSupport";

const exists = (uri: vscode.Uri) =>
  vscode.workspace.fs.stat(uri).then(
    () => true,
    () => false,
  );

export class Antora {
  private asked = false;

  constructor(
    private readonly state: vscode.Memento,
    private readonly changed: () => void,
  ) {
    this.publish();
  }

  get enabled(): boolean {
    return this.state.get<boolean>(KEY) === true;
  }

  private publish(): void {
    void vscode.commands.executeCommand("setContext", "asciidocrs.antora", this.enabled);
  }

  async enable(enabled: boolean): Promise<void> {
    await this.state.update(KEY, enabled);
    this.publish();
    this.changed();
  }

  /// Offers the support, once, for a document under an `antora.yml` (if the settings ask).
  async offer(document: vscode.TextDocument): Promise<void> {
    if (
      this.asked ||
      this.state.get(KEY) !== undefined ||
      document.languageId !== "asciidoc" ||
      !isFile(document.uri) ||
      !setting<boolean>("antora.showEnableAntoraPrompt", document.uri)
    ) {
      return;
    }
    const root = vscode.workspace.getWorkspaceFolder(document.uri)?.uri.fsPath;
    let directory = path.dirname(document.uri.fsPath);
    while (!(await exists(fileUri(path.join(directory, "antora.yml"))))) {
      const up = path.dirname(directory);
      if (directory === root || up === directory) {
        return;
      }
      directory = up;
    }
    this.asked = true;
    const yes = vscode.l10n.t("Yes");
    const never = vscode.l10n.t("Never");
    const answer = await vscode.window.showInformationMessage(
      vscode.l10n.t("This document is part of an Antora component. Enable the support of Antora?"),
      yes,
      vscode.l10n.t("Not now"),
      never,
    );
    if (answer === yes || answer === never) {
      await this.enable(answer === yes);
    }
  }
}
