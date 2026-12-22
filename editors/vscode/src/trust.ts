// Whether the code of a workspace may run in Asciidoctor.js: its extensions
// (`.asciidoctor/lib`) and its templates (`.asciidoctor/templates`). Asked once for each, and
// kept for the workspace; a workspace that isn't trusted has neither.

import * as vscode from "vscode";

export type Code = "lib" | "templates";

export class Trust {
  private readonly asking = new Map<Code, Promise<boolean>>();

  constructor(
    private readonly state: vscode.Memento,
    private readonly changed: () => void,
  ) {}

  private answer(code: Code): boolean | undefined {
    return this.state.get<boolean>(`trust.${code}`);
  }

  private async set(code: Code, value: boolean): Promise<void> {
    await this.state.update(`trust.${code}`, value);
    this.changed();
  }

  /// Whether the files may run. A preview doesn't wait for the answer: it renders again when
  /// it comes.
  async allows(code: Code, files: number, wait: boolean): Promise<boolean> {
    const known = this.answer(code);
    if (known !== undefined) {
      return known;
    }
    let question = this.asking.get(code);
    if (!question) {
      question = this.ask(code, files);
      this.asking.set(code, question);
    }
    return wait ? question : false;
  }

  private async ask(code: Code, files: number): Promise<boolean> {
    const yes = vscode.l10n.t("Yes, I trust the authors");
    const no = vscode.l10n.t("No, I don't trust the authors");
    const choice = await vscode.window.showWarningMessage(
      vscode.l10n.t(
        "Asciidoctor.js would run the code of {0} file(s) of this workspace, in {1}. Do you trust their authors?",
        files,
        `.asciidoctor/${code}`,
      ),
      yes,
      no,
    );
    // closing the question isn't an answer: it is asked again in the next session
    if (choice !== undefined) {
      await this.set(code, choice === yes);
    }
    return choice === yes;
  }

  /// Asks again, from a command.
  async select(code: Code): Promise<void> {
    const now = this.answer(code);
    const item = (value: boolean, label: string, description: string) => ({
      label: (now === value ? "• " : "") + label,
      description,
      value,
    });
    const directory = `.asciidoctor/${code}`;
    const choice = await vscode.window.showQuickPick([
      item(
        false,
        vscode.l10n.t("Untrusted"),
        vscode.l10n.t("The code in {0} doesn't run.", directory),
      ),
      item(true, vscode.l10n.t("Trusted"), vscode.l10n.t("The code in {0} runs.", directory)),
    ]);
    if (choice) {
      await this.set(code, choice.value);
    }
  }
}
