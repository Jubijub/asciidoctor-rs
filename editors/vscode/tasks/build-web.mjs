// Builds what runs in a browser, into out/web: the language server as WebAssembly
// (asciidocrs-lsp.wasm), its worker, and the extension in one file.
//
//     node tasks/build-web.mjs [--test]
//
// Needs Rust's target and tools: `rustup target add wasm32-wasip1`, `rustup component add
// llvm-tools`. With --test, also the test (src/test/web.ts).

import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";
import { build } from "esbuild";

const here = process.cwd();
const repository = resolve(here, "../..");
const out = join(here, "out", "web");
const src = join(here, "src");
mkdirSync(out, { recursive: true });

// zstd is C: its archive needs an `ar` that knows WebAssembly, which macOS's doesn't
const rustc = (...args) => execFileSync("rustc", args, { encoding: "utf8" });
const host = /^host: (.*)$/m.exec(rustc("-vV"))[1];
const ar = join(rustc("--print", "sysroot").trim(), "lib/rustlib", host, "bin/llvm-ar");
const windows = process.platform === "win32" ? ".exe" : "";
const env = { ...process.env };
if (existsSync(ar + windows)) {
  env.AR_wasm32_wasip1 ??= ar + windows;
}
execFileSync(
  "cargo",
  [
    ...["rustc", "--profile", "web", "--target", "wasm32-wasip1", "-p", "asciidocrs-lsp"],
    ...["--lib", "--crate-type", "cdylib", "--", "-C", "link-arg=-zstack-size=67108864"],
  ],
  { cwd: repository, env, stdio: "inherit" },
);
copyFileSync(
  join(repository, "target/wasm32-wasip1/web/asciidocrs_lsp.wasm"),
  join(out, "asciidocrs-lsp.wasm"),
);

// what takes the place of a module of Node.js, or of ours that needs it
const instead = {
  path: join(here, "node_modules/path-browserify/index.js"),
  fs: join(src, "web/none.ts"),
  os: join(src, "web/none.ts"),
  child_process: join(src, "web/none.ts"),
  "./platform": join(src, "web/platform.ts"),
  "./asciidoctor": join(src, "web/asciidoctor.ts"),
};
const browser = {
  name: "browser",
  setup(builder) {
    builder.onResolve({ filter: /^(path|fs|os|child_process|\.\/platform|\.\/asciidoctor)$/ }, (a) =>
      a.importer.includes("node_modules") ? undefined : { path: instead[a.path] },
    );
  },
};
const options = {
  bundle: true,
  minify: true,
  sourcemap: true,
  target: "es2022",
  platform: "browser",
  define: { "process.env": "{}", "process.platform": '"web"' },
  plugins: [browser],
  logLevel: "warning",
};
const extension = { ...options, format: "cjs", external: ["vscode"] };
await build({
  ...extension,
  entryPoints: [join(src, "extension.ts")],
  outfile: join(out, "extension.js"),
});
await build({
  ...options,
  format: "iife",
  entryPoints: [join(src, "web/worker.ts")],
  outfile: join(out, "worker.js"),
});
if (process.argv.includes("--test")) {
  await build({
    ...extension,
    entryPoints: [join(src, "test/web.ts")],
    outfile: join(out, "test.js"),
  });
}
