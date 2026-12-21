// Runs the extension's test in VS Code (an isolated instance: its own user data and
// extensions), against the debug build of asciidocrs-lsp. `npm test`; set VSCODE_PATH to use
// an installed VS Code rather than downloading one.

import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import { runTests } from "@vscode/test-electron";

async function main(): Promise<void> {
  const root = path.resolve(__dirname, "../..");
  const workspace = path.join(root, "test-workspace");
  const code = await runTests({
    vscodeExecutablePath: process.env.VSCODE_PATH,
    extensionDevelopmentPath: root,
    extensionTestsPath: path.join(__dirname, "suite"),
    // a short user data directory: the IPC socket in it must fit in 103 characters
    launchArgs: [
      workspace,
      "--disable-extensions",
      `--user-data-dir=${fs.mkdtempSync(path.join(os.tmpdir(), "adrs-"))}`,
    ],
  });
  process.exit(code);
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
