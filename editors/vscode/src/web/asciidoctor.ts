// Asciidoctor.js isn't an engine in a browser: it reads the files of a computer, and runs the
// extensions of the workspace. The language server converts everything.

import type * as vscode from "vscode";

export const usesAsciidoctor = (_document: vscode.Uri): boolean => false;

const none = (): never => {
  throw new Error("Asciidoctor.js needs VS Code on a computer");
};

export class Asciidoctor {
  render = none;
  export = none;
  dispose(): void {}
}
