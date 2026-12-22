// The page of a preview: the HTML the language server gives, with what a webview needs around
// it: a security policy, the stylesheets, the local copies of what the document would load
// from the web (highlight.js, Font Awesome, MathJax), the scripts of the preview.

import * as crypto from "crypto";
import * as path from "path";
import * as vscode from "vscode";

import { Security } from "./security";
import { Style, expand, folderOf, setting } from "./settings";

/// What `asciidoc/render` gives.
export interface Rendered {
  html: string;
  /// Whether the document has a stylesheet of its own.
  stylesheet: boolean;
  antora: boolean;
  /// The Kroki server, if it draws the diagrams.
  kroki: string | null;
  needsKroki: boolean;
  eqnums: string | null;
}

export interface Page {
  html: string;
  /// The part of the page that shows the document.
  body: string;
  /// What is around it: two pages with the same shell differ by their body only.
  shell: string;
  /// Whether scripts of the document change the page: it has to load anew each time.
  scripted: boolean;
  lineCount: number;
}

interface Context {
  webview: vscode.Webview;
  extension: vscode.Uri;
  document: vscode.TextDocument;
  security: Security;
  style: Style;
  state: { source: string; locked: boolean; line?: number; fragment?: string };
}

const STYLES: Record<Style, string[]> = {
  vscode: ["asciidoctor-editor.css", "asciidoctor-editor-enhancements.css"],
  asciidoctor: ["asciidoctor-default.css"],
  antora: ["asciidoctor-default.css", "asciidoctor-antora.css"],
  github: ["asciidoctor-default.css", "asciidoctor-github-colors.css", "asciidoctor-github.css"],
};

const escape = (text: string) =>
  text.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;");

/// The stylesheets and scripts other extensions add to AsciiDoc previews
/// (`asciidoc.previewStyles` and `asciidoc.previewScripts` in their manifests, as for the
/// Asciidoctor extension, whose own don't fit this preview).
export function contributed(): { styles: vscode.Uri[]; scripts: vscode.Uri[]; roots: vscode.Uri[] } {
  const found = { styles: [], scripts: [], roots: [] } as ReturnType<typeof contributed>;
  for (const extension of vscode.extensions.all) {
    if (extension.id.toLowerCase() === "asciidoctor.asciidoctor-vscode") {
      continue;
    }
    const contributes = extension.packageJSON?.contributes ?? {};
    const files = (name: string) =>
      (Array.isArray(contributes[name]) ? contributes[name] : [])
        .filter((file: unknown) => typeof file === "string")
        .map((file: string) => vscode.Uri.joinPath(extension.extensionUri, file));
    const styles = files("asciidoc.previewStyles");
    const scripts = files("asciidoc.previewScripts");
    if (styles.length + scripts.length > 0) {
      found.styles.push(...styles);
      found.scripts.push(...scripts);
      found.roots.push(extension.extensionUri);
    }
  }
  return found;
}

/// The configuration of MathJax 4 that does what Asciidoctor's does with MathJax 2, from the
/// Asciidoctor extension. The menu, the speech and the braille would load files that aren't
/// there; AsciiMath doesn't tell blocks from inline formulas, hence `compile`.
function mathjax(eqnums: string | null, fonts: string): string {
  const tags = (eqnums === "" ? "ams" : (eqnums ?? "none")).toLowerCase();
  return `MathJax = {
  loader: { load: ["input/asciimath", "[tex]/mhchem"], paths: { fonts: ${JSON.stringify(fonts)} } },
  output: { fontPath: ${JSON.stringify(`${fonts}/%%FONT%%`)} },
  options: {
    enableMenu: false,
    menuOptions: { settings: { enrich: false, speech: false, braille: false, assistiveMml: false } },
    ignoreHtmlClass: "nostem|nolatexmath|noasciimath"
  },
  tex: {
    packages: { "[+]": ["mhchem"] },
    inlineMath: [["\\\\(", "\\\\)"]],
    displayMath: [["\\\\[", "\\\\]"]],
    processEscapes: false,
    tags: ${JSON.stringify(["none", "ams", "all"].includes(tags) ? tags : "none")}
  },
  asciimath: { delimiters: [["\\\\$", "\\\\$"]] },
  startup: {
    ready() {
      const { AsciiMath } = MathJax._.input.asciimath_ts;
      const compile = AsciiMath.prototype.compile;
      AsciiMath.prototype.compile = function (math, document) {
        const start = math.start && math.start.node;
        const element = start && (start.nodeType === 1 ? start : start.parentElement);
        math.display = Boolean(element && element.closest(".stemblock"));
        const result = compile.call(this, math, document);
        const style = result.childNodes[0].childNodes.pop();
        style.childNodes.forEach((child) => result.appendChild(child));
        if (math.display) {
          result.attributes.set("display", "block");
        }
        return result;
      };
      MathJax.startup.defaultReady();
    }
  }
};`;
}

/// The URL a stylesheet of the settings loads from: a URL, or a file (relative to the folder
/// of the workspace, else of the document).
function stylesheet(sheet: string, context: Context): string {
  if (/^https?:/i.test(sheet)) {
    return sheet;
  }
  const { uri } = context.document;
  const file = /^file:/i.test(sheet)
    ? vscode.Uri.parse(sheet)
    : vscode.Uri.file(path.resolve(folderOf(uri), expand(sheet, uri)));
  return context.webview.asWebviewUri(file).toString();
}

export function page(rendered: Rendered, context: Context): Page {
  const { webview, extension, document, security, state } = context;
  const { uri } = document;
  const nonce = crypto.randomBytes(16).toString("hex");
  const media = (...file: string[]) =>
    webview.asWebviewUri(vscode.Uri.joinPath(extension, "media", ...file)).toString();
  const vendor = (...file: string[]) => media("vendor", ...file);
  const link = (href: string, source?: string) =>
    `<link rel="stylesheet" href="${escape(href)}"` +
    `${source === undefined ? "" : ` class="user-style" data-source="${escape(source)}"`}>`;
  const script = (src: string) => `<script nonce="${nonce}" src="${escape(src)}"></script>`;

  const parts =
    /^([\s\S]*?<head>)([\s\S]*?)<\/head>\s*<body([^>]*)>([\s\S]*)<\/body>[\s\S]*$/.exec(
      rendered.html,
    );
  let head = parts?.[2] ?? "";
  let body = parts?.[4] ?? rendered.html;
  const attributes = parts?.[3] ?? "";
  let highlight = "";
  let maths = "";

  // what Asciidoctor loads from the web, from the extension; its scripts by ours
  const cdn = /https?:\/\/cdnjs\.cloudflare\.com\/ajax\/libs\//.source;
  const local = (html: string) =>
    html
      .replace(new RegExp(`${cdn}font-awesome/[\\d.]+/`, "g"), () => `${vendor("font-awesome")}/`)
      .replace(
        new RegExp(`${cdn}highlight\\.js/[\\d.]+/styles/`, "g"),
        () => `${vendor("highlightjs", "styles")}/`,
      );
  head = local(head);
  body = body.replace(
    new RegExp(
      `<script src="${cdn}highlight\\.js/[\\d.]+/([^"]*)"></script>\\s*(?:<script>\\s*if \\(!hljs[\\s\\S]*?</script>\\s*)?`,
      "g",
    ),
    (_, file: string) => {
      highlight += script(vendor("highlightjs", ...file.split("/")));
      return "";
    },
  );
  body = body.replace(
    new RegExp(
      `<script type="text/x-mathjax-config">[\\s\\S]*?</script>\\s*<script src="${cdn}mathjax/[^"]*"></script>\\s*`,
      "g",
    ),
    () => {
      maths =
        `<script nonce="${nonce}">${mathjax(rendered.eqnums, vendor("mathjax", "output", "fonts"))}</script>\n` +
        script(vendor("mathjax", "tex-mml-chtml-mathjax-newcm.js"));
      return "";
    },
  );

  if (rendered.antora) {
    // as in the pages of an Antora site
    body = body.replace('<div id="content">', '<div id="content" class="doc">');
  }

  // the setting replaces the stylesheet of the document, which replaces the default one
  const own = setting<string>("preview.style", uri)?.trim();
  const others = contributed();
  const styles = others.styles.map((s) => link(webview.asWebviewUri(s).toString()));
  styles.push(link(media("editor-selection.css")), link(media("preview.css")));
  if (own) {
    styles.push(link(stylesheet(own, context), own));
  } else if (!rendered.stylesheet) {
    styles.push(...STYLES[context.style].map((s) => link(media(s))));
  }
  const additional = (setting<string[]>("preview.additionalStyles", uri) ?? []).map((s) =>
    link(stylesheet(s, context), s),
  );

  const editor = vscode.workspace.getConfiguration("editor", { uri, languageId: "asciidoc" });
  const classes = ["vscode-body"];
  if (editor.get<boolean>("scrollBeyondLastLine")) {
    classes.push("scrollBeyondLastLine");
  }
  if (editor.get<string>("wordWrap") !== "off") {
    classes.push("wordWrap");
  }
  if (setting<boolean>("preview.markEditorSelection", uri)) {
    classes.push("showEditorSelection");
  }
  const bodyAttributes = / class="/.test(attributes)
    ? attributes.replace(/ class="/, () => ` class="${classes.join(" ")} `)
    : `${attributes} class="${classes.join(" ")}"`;

  const variable = (name: string, value: unknown, unit = "") =>
    value ? `--asciidoc-${name}: ${String(value).replace(/[;{}]/g, "")}${unit}; ` : "";
  const variables =
    variable("font-family", setting("preview.fontFamily", uri)) +
    variable("font-size", setting("preview.fontSize", uri), "px") +
    variable("line-height", setting("preview.lineHeight", uri));

  const policy = security.policy(uri, webview.cspSource, nonce, rendered.kroki ?? undefined);
  const data = {
    ...state,
    id: nonce,
    lineCount: document.lineCount,
    scrollPreview: setting<boolean>("preview.scrollPreviewWithEditor", uri),
    scrollEditor: setting<boolean>("preview.scrollEditorWithPreview", uri),
    doubleClick: setting<boolean>("preview.doubleClickToSwitchToEditor", uri),
    warn: security.warns,
    viz: vendor("plantuml", "viz-global.js"),
    plantuml: vendor("plantuml", "plantuml.js"),
    mermaid: vendor("mermaid", "mermaid.esm.min.mjs"),
    elk: vendor("layout-elk", "mermaid-layout-elk.esm.min.mjs"),
    zenuml: vendor("mermaid-zenuml", "mermaid-zenuml.esm.min.mjs"),
    texts: {
      blocked: vscode.l10n.t("Some content in this document has been disabled."),
      blockedTitle: vscode.l10n.t("Potentially unsafe content was disabled in this preview."),
      stale: vscode.l10n.t("This image could not be updated: the previous version is displayed."),
      timeout: vscode.l10n.t("PlantUML rendering timed out"),
      load: vscode.l10n.t("Unable to load {0}"),
    },
  };
  // the menu of the page is ours: there is nothing to cut or paste in it
  const menu = JSON.stringify({ preventDefaultContextMenuItems: true });
  const lang = /<html([^>]*)>/.exec(rendered.html)?.[1] ?? "";

  const html = `<!DOCTYPE html>
<html${lang} style="${escape(variables)}">
<head>
<meta charset="UTF-8">
${policy ? `<meta http-equiv="Content-Security-Policy" content="${escape(policy)}">` : ""}
<meta id="preview-data" data-preview="${escape(JSON.stringify(data))}">
<base href="${escape(webview.asWebviewUri(uri).toString())}">
${script(media("early.js"))}
${styles.join("\n")}
${head}
${additional.join("\n")}
</head>
<body${bodyAttributes} data-preview-style="${context.style}" data-vscode-context="${escape(menu)}">
<div id="preview-root">
${body}
</div>
${highlight}
${maths}
${script(media("preview.js"))}
${others.scripts.map((s) => script(webview.asWebviewUri(s).toString())).join("\n")}
</body>
</html>`;
  const behaviour = [state.locked, data.scrollPreview, data.scrollEditor, data.doubleClick, data.warn];
  const around = [bodyAttributes, context.style, variables, policy, highlight, maths];
  const shell = [head, ...around, ...styles, ...additional, ...behaviour]
    .join("\n")
    // the title of the page isn't shown
    .replace(/<title>[\s\S]*?<\/title>/, "")
    .replaceAll(nonce, "");
  // numbered equations depend on those before them: all are typeset again
  const numbered = maths !== "" && !["none", null].includes(rendered.eqnums);
  const scripted = numbered || /<script\b/i.test(body + head);
  return { html, body, shell, scripted, lineCount: document.lineCount };
}
