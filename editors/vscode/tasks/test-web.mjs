// Runs the extension's test in VS Code for the Web, in a headless Chromium (Playwright's:
// `npx playwright install chromium`).

import { execFileSync } from "node:child_process";
import { runTests } from "@vscode/test-web";

execFileSync(process.execPath, ["tasks/build-web.mjs", "--test"], { stdio: "inherit" });
await runTests({
  browserType: "chromium",
  quality: "stable",
  extensionDevelopmentPath: process.cwd(),
  extensionTestsPath: `${process.cwd()}/out/web/test.js`,
  folderPath: `${process.cwd()}/test-workspace`,
});
