// Copies what the preview loads from node_modules into media/vendor (and the fonts of its
// stylesheets into media/fonts): MathJax, Mermaid, PlantUML, highlight.js, Font Awesome.

import { cpSync, mkdirSync, rmSync } from "node:fs";
import { join } from "node:path";

const modules = join(process.cwd(), "node_modules");
const vendor = join(process.cwd(), "media", "vendor");
const fonts = join(process.cwd(), "media", "fonts");
rmSync(vendor, { recursive: true, force: true });
rmSync(fonts, { recursive: true, force: true });

const copy = (from, to, filter = () => true) => {
  mkdirSync(join(to, ".."), { recursive: true });
  cpSync(join(modules, from), to, { recursive: true, filter });
};

// MathJax: the TeX, MathML and CommonHTML component with its font; AsciiMath and mhchem apart
const mathjax = join(vendor, "mathjax");
const newcm = "@mathjax/mathjax-newcm-font";
const mhchem = "@mathjax/mathjax-mhchem-font-extension";
copy(`${newcm}/tex-mml-chtml-mathjax-newcm.js`, join(mathjax, "tex-mml-chtml-mathjax-newcm.js"));
copy("mathjax/input/asciimath.js", join(mathjax, "input/asciimath.js"));
copy("mathjax/input/tex/extensions/mhchem.js", join(mathjax, "input/tex/extensions/mhchem.js"));
for (const dir of ["woff2", "dynamic"]) {
  copy(`${newcm}/chtml/${dir}`, join(mathjax, "output/fonts/mathjax-newcm/chtml", dir));
}
copy(`${mhchem}/chtml.js`, join(mathjax, "output/fonts/mathjax-mhchem-font-extension/chtml.js"));
copy(
  `${mhchem}/chtml/woff2`,
  join(mathjax, "output/fonts/mathjax-mhchem-font-extension/chtml/woff2"),
);
copy("mathjax/LICENSE", join(mathjax, "LICENSE"));

// Mermaid, its ELK layout and ZenUML: the modules, without types and source maps
const code = (path) => !/\.(d\.ts|map)$/.test(path);
copy("mermaid/dist/mermaid.esm.min.mjs", join(vendor, "mermaid/mermaid.esm.min.mjs"));
copy("mermaid/dist/chunks/mermaid.esm.min", join(vendor, "mermaid/chunks/mermaid.esm.min"), code);
copy("mermaid/LICENSE", join(vendor, "mermaid/LICENSE"));
for (const name of ["layout-elk", "mermaid-zenuml"]) {
  const entry = name === "layout-elk" ? "mermaid-layout-elk.esm.min" : "mermaid-zenuml.esm.min";
  const dist = `@mermaid-js/${name}/dist`;
  copy(`${dist}/${entry}.mjs`, join(vendor, name, `${entry}.mjs`));
  copy(`${dist}/chunks/${entry}`, join(vendor, name, "chunks", entry), code);
}

for (const file of ["plantuml.js", "viz-global.js", "LICENSE"]) {
  copy(`@plantuml/core/${file}`, join(vendor, "plantuml", file));
}

// highlight.js, laid out as on its CDN
for (const file of ["highlight.min.js", "languages", "styles", "LICENSE"]) {
  copy(`@highlightjs/cdn-assets/${file}`, join(vendor, "highlightjs", file));
}

copy("font-awesome/css/font-awesome.min.css", join(vendor, "font-awesome/css/font-awesome.min.css"));
copy("font-awesome/fonts", join(vendor, "font-awesome/fonts"));

const font = (family, files) => {
  for (const file of files) {
    copy(`@fontsource/${family}/files/${file}`, join(fonts, file));
  }
};
font(
  "noto-serif",
  ["400-italic", "400-normal", "700-normal", "700-italic"].map((f) => `noto-serif-all-${f}.woff`),
);
font(
  "open-sans",
  ["italic", "normal"].map((f) => `open-sans-latin-variable-full-${f}.woff2`),
);
font(
  "roboto",
  ["400-normal", "400-italic", "500-normal", "500-italic"].map((f) => `roboto-latin-${f}.woff2`),
);
font(
  "roboto-mono",
  ["italic", "normal"].map((f) => `roboto-mono-latin-variable-wghtOnly-${f}.woff2`),
);
