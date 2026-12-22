// The other engine: Asciidoctor.js, which the extension has in its package, for the previews
// and the HTML and DocBook exports (`asciidocrs.engine`). It runs what only it can: the
// extensions of the workspace (`.asciidoctor/lib`), those of other VS Code extensions, and
// templates (`.asciidoctor/templates`). The language server still knows the documents: it gives
// the attributes (settings, `.asciidoctorconfig`, Antora) and finds Antora's resources.

import * as fs from "fs";
import { createRequire } from "module";
import * as path from "path";
import * as vscode from "vscode";
import { LanguageClient } from "./platform";

import type { Rendered } from "./page";
import { conversion, expand, folderOf, setting } from "./settings";
import { Trust } from "./trust";

type Node = any;

/// What `asciidoc/context` gives.
interface Context {
  /// The attributes given to the document: `name@` can be changed by it; null unsets one.
  attributes: [string, string | null][];
  antora: boolean;
  /// The diagrams Kroki draws.
  diagrams: string[];
  /// What draws the diagrams of an exported page.
  scripts: { mermaid: string; plantuml: string };
}

/// What `asciidoc/resolve` gives for a resource id of Antora.
interface Resource {
  target?: string;
  /// Whether the target is a page, without its extension.
  page?: boolean;
  title?: string;
}

const MERMAID = "data:text/vnd.mermaid;base64,";
const PLANTUML = "data:text/vnd.plantuml;base64,";
/// Marks the items of the lists, which aren't converted one by one: a role, then `data-line`.
const LINE = "asciidocrs-line-";
/// The highlighters of the other implementations: highlight.js stands in for them.
const HIGHLIGHTERS = ["shiki", "rouge", "coderay", "pygments"];

const load = createRequire(__filename);

/// Loaded when it is first used: most don't use it.
function library(): any {
  const core = load("@asciidoctor/core");
  if (!core.SyntaxHighlighter.for("shiki")) {
    core.SyntaxHighlighter.register(core.SyntaxHighlighter.for("highlight.js"), ...HIGHLIGHTERS);
  }
  return core;
}

export function usesAsciidoctor(document: vscode.Uri): boolean {
  return setting<string>("engine", document) === "asciidoctor.js";
}

/// Adds an attribute to the first element of some HTML.
function mark(html: unknown, line: number): unknown {
  return typeof html === "string"
    ? html.replace(/^(\s*<[a-z][a-z0-9-]*)/i, (_, name) => `${name} data-line="${line}"`)
    : html;
}

/// The attributes as Asciidoctor.js takes them; the last one of a name counts.
export function attributesOf(given: [string, string | null][]): Record<string, string | null> {
  const last = new Map<string, [string, string | null]>();
  for (const [name, value] of given) {
    last.set(name.replace(/[!@]+/g, ""), [name, value]);
  }
  const attributes: Record<string, string | null> = {};
  for (const [bare, [name, value]] of last) {
    const soft = name.endsWith("@");
    if (value === null || name.includes("!")) {
      attributes[soft ? `!${bare}@` : `!${bare}`] = "";
    } else {
      attributes[name] = value;
    }
  }
  return attributes;
}

export class Asciidoctor implements vscode.Disposable {
  private readonly log = vscode.window.createOutputChannel("Asciidoctor.js", { log: true });
  private readonly shown = new Set<string>();
  private readonly subscriptions: vscode.Disposable[] = [this.log];
  /// Conversions run one after the other: extensions may share things between them.
  private last: Promise<unknown> = Promise.resolve();

  constructor(
    private readonly trust: Trust,
    changed: () => void,
  ) {
    const watcher = vscode.workspace.createFileSystemWatcher("**/.asciidoctor/{lib,templates}/**");
    this.subscriptions.push(
      watcher,
      watcher.onDidChange(changed),
      watcher.onDidCreate(changed),
      watcher.onDidDelete(changed),
    );
  }

  dispose(): void {
    this.subscriptions.forEach((s) => s.dispose());
  }

  private inTurn<T>(run: () => Promise<T>): Promise<T> {
    const next = this.last.then(run, run);
    this.last = next.catch(() => undefined);
    return next;
  }

  /// Tells of an error, once.
  private fail(what: string, error: unknown): void {
    const message = `${what}: ${error instanceof Error ? error.message : String(error)}`;
    this.log.error(message);
    if (!this.shown.has(message)) {
      this.shown.add(message);
      void vscode.window.showErrorMessage(message);
    }
  }

  /// The directories of templates: those of the settings, and `.asciidoctor/templates` of the
  /// workspace folders if their authors are trusted.
  private async templates(document: vscode.Uri, wait: boolean): Promise<string[]> {
    if (!vscode.workspace.isTrusted) {
      return [];
    }
    const given = setting<unknown>("preview.templates", document);
    const found = new Set(
      (Array.isArray(given) ? given : [])
        .filter((dir): dir is string => typeof dir === "string" && dir !== "")
        .map((dir) => path.resolve(folderOf(document), expand(dir, document))),
    );
    const own = (vscode.workspace.workspaceFolders ?? [])
      .map((folder) => path.join(folder.uri.fsPath, ".asciidoctor", "templates"))
      .filter((dir) => fs.existsSync(dir) && !found.has(dir));
    const files = own.length > 0 ? await this.files("templates/**/*") : [];
    if (files.length > 0 && (await this.trust.allows("templates", files.length, wait))) {
      own.forEach((dir) => found.add(dir));
    }
    return [...found];
  }

  private async files(pattern: string): Promise<string[]> {
    const found = await vscode.workspace.findFiles(`.asciidoctor/${pattern}`, null);
    return found.map((uri) => uri.fsPath).sort();
  }

  /// The extensions: those for diagrams, those of other VS Code extensions
  /// (`asciidoc.asciidoctorExtensions` in their manifests, as for the Asciidoctor extension),
  /// those of the workspace if their authors are trusted.
  private async registry(
    document: vscode.Uri,
    context: Context,
    mode: "preview" | "export",
    html: boolean,
    kroki: boolean,
  ): Promise<Node> {
    const registry = library().Extensions.create();
    if (kroki) {
      load("asciidoctor-kroki").register(registry);
    } else if (html) {
      registry.block("plantuml", diagram("plantuml"));
    }
    if (html) {
      registry.block("mermaid", diagram("mermaid"));
    }
    for (const extension of vscode.extensions.all) {
      if (!extension.packageJSON?.contributes?.["asciidoc.asciidoctorExtensions"]) {
        continue;
      }
      try {
        const api: any = await extension.activate();
        await api.registerAsciidoctorExtensions(registry, { mode, documentUri: document });
      } catch (error) {
        this.fail(extension.id, error);
      }
    }
    if (
      vscode.workspace.isTrusted &&
      setting<boolean>("extensions.registerWorkspaceExtensions", document)
    ) {
      const files = await this.files("lib/**/*.js");
      const wait = mode === "export";
      if (files.length > 0 && (await this.trust.allows("lib", files.length, wait))) {
        for (const file of files) {
          try {
            load(file).register(registry);
          } catch (error) {
            this.fail(file, error);
          }
        }
      }
    }
    if (html && mode === "export") {
      registry.postprocessor(function (this: any) {
        this.process((_: Node, output: string) => {
          const scripts =
            (output.includes(`src="${MERMAID}`) ? context.scripts.mermaid : "") +
            (output.includes(`src="${PLANTUML}`) ? context.scripts.plantuml : "");
          const end = output.lastIndexOf("</body>");
          return end < 0 ? output + scripts : output.slice(0, end) + scripts + output.slice(end);
        });
      });
    }
    return registry;
  }

  /// What both conversions are given.
  private async options(
    client: LanguageClient,
    document: vscode.TextDocument,
    more: Record<string, unknown>,
    mode: "preview" | "export",
    html: boolean,
  ): Promise<{ options: any; context: Context; watch: (doc: Node) => void; restore: () => void }> {
    const uri = document.uri;
    const given = conversion(uri);
    const request = { textDocument: { uri: client.code2ProtocolConverter.asUri(uri) } };
    const context = await client.sendRequest<Context | null>("asciidoc/context", {
      ...request,
      attributes: { ...given.attributes, ...more },
    });
    if (!context) {
      throw new Error(`the language server doesn't have ${uri.toString()}`);
    }
    // a changed file is loaded again, with what it loads
    const loaded = `${path.sep}.asciidoctor${path.sep}`;
    for (const file of Object.keys(load.cache).filter((f) => f.includes(loaded))) {
      delete load.cache[file];
    }
    const templates = await this.templates(uri, mode === "export");
    const registry = await this.registry(uri, context, mode, html, given.kroki);
    const attributes = attributesOf(context.attributes);
    if (uri.scheme === "file") {
      const { dir, name, ext } = path.parse(uri.fsPath);
      Object.assign(attributes, {
        docdir: dir,
        docfile: uri.fsPath,
        docname: name,
        docfilesuffix: ext,
      });
    }

    const resolve = (id: string, family: string, imagesdir = false) =>
      client.sendRequest<Resource | null>("asciidoc/resolve", { ...request, id, family, imagesdir });
    if (context.antora) {
      // the directive again, with the file its resource id names
      const files = new Set<string>();
      registry.includeProcessor(function (this: any) {
        this.handles(
          (_: Node, target: string) =>
            !files.has(target) && /[$:@]/.test(target) && !/^https?:/.test(target),
        );
        this.process(async (_: Node, reader: Node, target: string, attrs: Node) => {
          const file = (await resolve(target, "include"))?.target ?? target;
          files.add(file);
          const list = Object.entries(attrs)
            .filter(([name]) => !/^\d+$/.test(name) && !name.endsWith("-option"))
            .map(([name, value]) => `${name}="${String(value).replace(/"/g, '\\"')}"`);
          reader.unshiftLine(`include::${file}[${list.join(",")}]`);
          // a line put back isn't preprocessed: this one hasn't been seen yet
          reader._lookAhead--;
        });
      });
    }

    // the converter of the document, whichever it is, with what the preview and Antora need
    const converters = new Map<Node, () => void>();
    const main = attributes.docfile ?? undefined;
    const watch = (doc: Node) => {
      const converter = doc.converter;
      if (!converter || converters.has(converter)) {
        return;
      }
      const own = Object.prototype.hasOwnProperty.call(converter, "convert");
      const convert = converter.convert;
      converters.set(converter, () => {
        if (own) {
          converter.convert = convert;
        } else {
          delete converter.convert;
        }
      });
      const lineOf = (node: Node): number | undefined => {
        const at = node.sourceLocation;
        return at?.lineno > 0 && (at.file ?? undefined) === main ? at.lineno - 1 : undefined;
      };
      converter.convert = async function (node: Node, transform?: string, opts?: unknown) {
        if (context.antora) {
          await toResource(node, resolve);
        }
        if (mode === "preview" && ["ulist", "olist", "colist"].includes(node.nodeName)) {
          for (const item of node.blocks) {
            const line = lineOf(item);
            if (line !== undefined && !item.role?.includes(LINE)) {
              item.addRole(`${LINE}${line}`);
            }
          }
        }
        const output = await convert.call(this, node, transform, opts);
        const block = mode === "preview" && !/^(document|inline)/.test(node.nodeName) && !transform;
        const line = block ? lineOf(node) : undefined;
        return line === undefined ? output : mark(output, line);
      };
    };
    registry.preprocessor(function (this: any) {
      this.process((doc: Node, reader: Node) => {
        watch(doc);
        return reader;
      });
    });

    const options: any = {
      attributes,
      extension_registry: registry,
      safe: "unsafe",
      standalone: true,
      sourcemap: true,
      logger: this.logger(uri),
    };
    if (given.baseDir) {
      options.base_dir = given.baseDir;
    }
    if (templates.length > 0) {
      options.template_dirs = templates;
      options.template_cache = false;
    }
    return { options, context, watch, restore: () => converters.forEach((undo) => undo()) };
  }

  /// A logger that writes in the output channel.
  private logger(document: vscode.Uri): Node {
    const { MemoryLogger } = library();
    const logger = MemoryLogger.create();
    const add = logger.add.bind(logger);
    logger.add = (...args: unknown[]) => {
      add(...args);
      const message = logger.messages.pop();
      const at = message.getSourceLocation();
      const place = `${at?.path ?? path.basename(document.path)}${at?.lineno ? `:${at.lineno}` : ""}`;
      const text = `${place}: ${message.getText()}`;
      if (["ERROR", "FATAL"].includes(message.getSeverity())) {
        this.log.error(text);
      } else if (message.getSeverity() === "WARN") {
        this.log.warn(text);
      } else {
        this.log.info(text);
      }
      return true;
    };
    return logger;
  }

  /// The document as `asciidoc/render` gives it.
  render(
    client: LanguageClient,
    document: vscode.TextDocument,
    attributes: Record<string, unknown>,
    languages: string,
  ): Promise<Rendered> {
    return this.inTurn(async () => {
      const more = { "stylesheet@": null, ...attributes };
      const { options, context, watch, restore } = await this.options(
        client,
        document,
        more,
        "preview",
        true,
      );
      try {
        const doc = await library().load(document.getText(), options);
        // the header may have chosen another backend
        watch(doc);
        const kroki = conversion(document.uri).kroki;
        const blocks: Node[] = doc.findBy({}) ?? [];
        const needsKroki =
          !kroki &&
          blocks.some(
            (b) =>
              ["listing", "literal"].includes(b.context) && context.diagrams.includes(b.style),
          );
        highlighted(doc, blocks, languages);
        const html = String(await doc.convert());
        return {
          html: html.replace(
            new RegExp(` class="(?:([^"]*) )?${LINE}(\\d+)"`, "g"),
            (_, roles: string | undefined, line: string) =>
              `${roles ? ` class="${roles}"` : ""} data-line="${line}"`,
          ),
          stylesheet: Boolean(doc.getAttribute("stylesheet")),
          antora: context.antora,
          kroki: kroki ? doc.getAttribute("kroki-server-url") || "https://kroki.io" : null,
          needsKroki,
          eqnums: doc.getAttribute("eqnums") ?? null,
        };
      } finally {
        restore();
      }
    });
  }

  /// Writes the document as HTML or DocBook 5; the path written.
  export(
    client: LanguageClient,
    document: vscode.TextDocument,
    format: "html" | "docbook5",
    output: string | undefined,
    attributes: Record<string, unknown>,
  ): Promise<string> {
    return this.inTurn(async () => {
      const html = format === "html";
      const { dir, name } = path.parse(document.uri.fsPath);
      const file = output ?? path.join(dir, `${name}.${html ? "html" : "xml"}`);
      const { options, restore } = await this.options(client, document, attributes, "export", html);
      try {
        await library().convert(document.getText(), {
          ...options,
          backend: html ? "html5" : "docbook5",
          to_file: file,
          mkdirs: true,
        });
      } finally {
        restore();
      }
      return file;
    });
  }
}

/// A block of a diagram: an image holding its source, for a script to draw, as those of the
/// language server.
function diagram(kind: "mermaid" | "plantuml") {
  return function (this: any) {
    this.onContext("listing", "literal");
    // as asciidoctor-kroki's
    this.positionalAttributes("target", "format");
    this.process(async (parent: Node, reader: Node, attrs: Record<string, any>) => {
      let source: string = reader.getString();
      if (attrs.subs) {
        source = await parent.applySubs(source, parent.resolveSubs(attrs.subs));
      }
      if (kind === "plantuml" && !/^\s*@start/m.test(source)) {
        source = `@startuml\n${source}\n@enduml`;
      }
      const { title, caption, id, target, format, opts, subs, ...others } = attrs;
      const role = `${kind}block`;
      const block = this.createImageBlock(parent, {
        ...others,
        role: attrs.role ? `${role} ${attrs.role}` : role,
        target:
          (kind === "mermaid" ? MERMAID : PLANTUML) + Buffer.from(source).toString("base64"),
        alt: attrs.alt ?? title ?? "Diagram",
      });
      if (title) {
        block.title = title;
      }
      if (id) {
        block.id = id;
      }
      block.assignCaption(caption, "figure");
      return block;
    });
  };
}

/// Has highlight.js load the languages of the code, unless the document says which.
function highlighted(doc: Node, blocks: Node[], languages: string): void {
  if (doc.hasAttribute("highlightjs-languages")) {
    return;
  }
  const used = new Set<string>(
    blocks.filter((b) => b.context === "listing").map((b) => String(b.getAttribute("language"))),
  );
  const known = [...used].filter(
    (l) => /^[\w+#-]+$/.test(l) && fs.existsSync(path.join(languages, `${l}.min.js`)),
  );
  if (known.length > 0) {
    doc.setAttribute("highlightjs-languages", known.join(","));
  }
}

/// Gives the images and the references of an Antora document their files.
async function toResource(
  node: Node,
  resolve: (id: string, family: string, imagesdir?: boolean) => Promise<Resource | null>,
): Promise<void> {
  if (node.nodeName === "image" || (node.nodeName === "inline_image" && node.type !== "icon")) {
    const inline = node.nodeName === "inline_image";
    const target = inline ? node.target : node.getAttribute("target");
    const imagesdir = Boolean(node.document.getAttribute("imagesdir"));
    const found = target && (await resolve(target, "image", imagesdir))?.target;
    if (!found) {
      return;
    }
    if (inline) {
      node.target = found;
    } else {
      node.setAttribute("target", found);
    }
    // the text Asciidoctor makes from the target
    if (node.getAttribute("alt") === node.getAttribute("default-alt")) {
      const alt = path.posix.parse(found.replace(/\\/g, "/")).name.replace(/[_-]/g, " ");
      node.setAttribute("alt", alt);
      node.setAttribute("default-alt", alt);
    }
  } else if (node.nodeName === "inline_anchor" && node.type === "xref" && node.attributes.path) {
    const { path: written, fragment } = node.attributes;
    const doc = node.document;
    const suffix = doc.getAttribute("relfilesuffix") ?? doc.getAttribute("outfilesuffix") ?? "";
    const id =
      suffix && written.endsWith(suffix) ? `${written.slice(0, -suffix.length)}.adoc` : written;
    const found = await resolve(id, "page");
    if (found?.target) {
      node.attributes.path = found.target + (found.page ? suffix : "");
      node.target = node.attributes.path + (fragment ? `#${fragment}` : "");
      if (!node.text && found.title) {
        node.text = found.title.replace(/&/g, "&amp;").replace(/</g, "&lt;");
      }
    }
  }
}
