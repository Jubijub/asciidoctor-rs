// The script of a preview: it draws what the document leaves to scripts (formulas, diagrams,
// code), takes the updates without loading the page again, scrolls with the editor, marks the
// block of its cursor, and hands the links to files and the double clicks to the extension.
// The blocks have the line of their source, from 0, in `data-line`.

"use strict";

(() => {
  const vscode = acquireVsCodeApi();
  const data = JSON.parse(document.getElementById("preview-data").dataset.preview);
  const root = document.getElementById("preview-root");
  const post = (message) => vscode.postMessage({ ...message, source: data.source });

  // The page as it was, if VS Code made it again after hiding it; else as the extension says.
  const kept = vscode.getState();
  const again = kept && kept.id === data.id;
  const state = {
    id: data.id,
    source: data.source,
    locked: data.locked,
    line: again ? kept.line : data.line,
  };
  vscode.setState(state);

  // --- Problems -----------------------------------------------------------------------------

  const problems = window.previewProblems;
  const tell = () => {
    if (problems.blocked && data.warn && !document.getElementById("preview-warning")) {
      const warning = document.createElement("a");
      warning.id = "preview-warning";
      warning.textContent = data.texts.blocked;
      warning.title = data.texts.blockedTitle;
      warning.setAttribute("role", "button");
      warning.addEventListener("click", () => post({ type: "security" }));
      document.body.append(warning);
    }
    if (problems.styles.length > 0) {
      post({ type: "styleErrors", styles: problems.styles.splice(0) });
    }
  };
  problems.changed = tell;

  // --- Lines and scrolling ------------------------------------------------------------------

  /// The blocks from top to bottom, with their lines; the end of the page is after the last.
  function anchors() {
    const found = [];
    const all = [...root.querySelectorAll("[data-line]")]
      .filter((element) => element.getClientRects().length > 0)
      .map((element) => ({
        line: Number(element.dataset.line),
        top: element.getBoundingClientRect().top + window.scrollY,
      }))
      .sort((a, b) => a.line - b.line || a.top - b.top);
    for (const anchor of all) {
      const last = found[found.length - 1];
      // columns and floating blocks can go back up
      if (!last || (anchor.line > last.line && anchor.top >= last.top)) {
        found.push(anchor);
      }
    }
    const end = { line: data.lineCount, top: root.getBoundingClientRect().bottom + window.scrollY };
    if (document.body.classList.contains("scrollBeyondLastLine")) {
      end.top -= parseFloat(getComputedStyle(root).paddingBottom) || 0;
    }
    if (found.length === 0 || found[0].line > 0) {
      found.unshift({ line: 0, top: 0 });
    }
    if (end.line > found[found.length - 1].line) {
      found.push(end);
    }
    return found;
  }

  /// Goes from one of the measures of the anchors to the other, between two of them.
  function convert(value, from, to) {
    const all = anchors();
    let i = all.findLastIndex((anchor) => anchor[from] <= value);
    i = Math.max(0, i);
    const before = all[i];
    const after = all[i + 1];
    if (!after || after[from] === before[from]) {
      return before[to];
    }
    const part = Math.max(0, (value - before[from]) / (after[from] - before[from]));
    return before[to] + part * (after[to] - before[to]);
  }

  const lineAt = (y) => convert(y, "top", "line");
  const topOf = (line) => (line <= 0 ? 0 : convert(line, "line", "top"));

  // the scrolling that isn't the user's: not sent to the editor
  let quietUntil = 0;
  const quiet = (ms) => (quietUntil = Math.max(quietUntil, Date.now() + ms));
  const scrollTo = (y) => {
    quiet(250);
    window.scrollTo(window.scrollX, Math.max(0, y));
  };

  /// Keeps the page at a place while what it loads and draws changes its height: until
  /// nothing has moved for a while, or the user scrolls.
  let hold;
  function holdAt(place) {
    if (!hold) {
      const move = () => {
        hold.place();
        clearTimeout(hold.timer);
        hold.timer = setTimeout(settle, 500);
      };
      const settle = () =>
        document.readyState === "complete" && busy === 0 ? release() : (hold.timer = setTimeout(settle, 500));
      const observer = new ResizeObserver(move);
      const inputs = ["wheel", "touchstart", "keydown", "mousedown"];
      const user = () => {
        release();
        quietUntil = 0;
      };
      const release = () => {
        clearTimeout(hold.timer);
        observer.disconnect();
        inputs.forEach((name) => window.removeEventListener(name, user, true));
        hold = undefined;
      };
      hold = { place };
      observer.observe(root);
      inputs.forEach((name) => window.addEventListener(name, user, { capture: true, passive: true }));
      hold.timer = setTimeout(settle, 500);
    }
    hold.place = place;
    place();
  }
  const holdLine = (line) => holdAt(() => scrollTo(topOf(line)));

  let scrolling = false;
  window.addEventListener("scroll", () => {
    if (scrolling) {
      return;
    }
    scrolling = true;
    setTimeout(() => {
      scrolling = false;
      if (hold || Date.now() < quietUntil) {
        return;
      }
      const bottom = window.scrollY + window.innerHeight >= document.documentElement.scrollHeight - 4;
      const line = window.scrollY === 0 ? 0 : lineAt(window.scrollY);
      state.line = line;
      vscode.setState(state);
      if (!data.scrollEditor) {
        post({ type: "didScroll", line });
      } else if (bottom && line > 0 && !document.body.classList.contains("scrollBeyondLastLine")) {
        post({ type: "revealLine", line: Math.max(0, data.lineCount - 1), atBottom: true });
      } else {
        post({ type: "revealLine", line });
      }
    }, 50);
  });

  // --- The block of the cursor --------------------------------------------------------------

  let marked;
  let cursor;
  function mark(line) {
    marked?.classList.remove("code-active-line");
    marked = undefined;
    if (line === undefined) {
      return;
    }
    for (const element of root.querySelectorAll("[data-line]")) {
      const at = Number(element.dataset.line);
      if (at <= line && (!marked || at >= Number(marked.dataset.line))) {
        marked = element;
      }
    }
    marked?.classList.add("code-active-line");
  }

  // --- Drawing ------------------------------------------------------------------------------

  // what is being drawn or loaded
  let busy = 0;
  const during = (promise) => {
    busy++;
    return promise.finally(() => busy--);
  };

  /// Highlights code with highlight.js, which only reads its text: the callout numbers are
  /// put back where they were, and the other markup (of `subs`) around its text.
  function highlight(code) {
    if (!window.hljs || code.dataset.highlighted) {
      return;
    }
    const offset = (node) => {
      const range = document.createRange();
      range.setStart(code, 0);
      range.setEndBefore(node);
      return range.toString().length;
    };
    const numbers = [];
    for (const number of code.querySelectorAll(".conum")) {
      const nodes = [number];
      if (number.matches("i") && number.nextSibling?.nodeName === "B") {
        nodes.push(number.nextSibling);
      }
      numbers.push({ at: offset(number), nodes });
      nodes.forEach((node) => node.remove());
    }
    const markup = [...code.querySelectorAll("*")].map((element) => {
      const at = offset(element);
      return { at, end: at + element.textContent.length, element: element.cloneNode(false) };
    });
    code.textContent = code.textContent;
    window.hljs.highlightElement(code);

    /// The pieces of text between two offsets, cut out of their nodes.
    const texts = (start, end) => {
      const walker = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
      const all = [];
      while (walker.nextNode()) {
        all.push(walker.currentNode);
      }
      const pieces = [];
      let at = 0;
      for (let node of all) {
        const { length } = node;
        const from = Math.max(start, at) - at;
        const to = Math.min(end, at + length) - at;
        if (from < to) {
          if (from > 0) {
            node = node.splitText(from);
          }
          if (to - from < node.length) {
            node.splitText(to - from);
          }
          pieces.push(node);
        }
        at += length;
      }
      return pieces;
    };
    // the outer elements are first: the inner ones go in them
    for (const { at, end, element } of markup) {
      for (const piece of texts(at, end)) {
        const wrapper = element.cloneNode(false);
        piece.replaceWith(wrapper);
        wrapper.append(piece);
      }
    }
    for (const { at, nodes } of numbers) {
      const before = at > 0 ? texts(at - 1, at)[0] : undefined;
      if (before) {
        // several at a place are in their order
        let last = before;
        while (last.nextSibling?.nodeType === 1 && last.nextSibling.dataset.number) {
          last = last.nextSibling;
        }
        nodes.forEach((node) => (node.dataset.number = "true"));
        last.after(...nodes);
      } else {
        code.prepend(...nodes);
      }
    }
  }

  let typesetting = Promise.resolve();
  function typeset(elements) {
    const { MathJax } = window;
    if (MathJax?.startup) {
      typesetting = typesetting
        .then(() => MathJax.startup.promise)
        .then(() => MathJax.typesetPromise(elements.filter((e) => e.isConnected)))
        .catch((error) => console.error("MathJax", error));
      void during(typesetting);
    }
  }

  const MERMAID = "data:text/vnd.mermaid;base64,";
  const PLANTUML = "data:text/vnd.plantuml;base64,";
  const diagrams = `img[src^="${MERMAID}"], img[src^="${PLANTUML}"]`;
  // two of the stylesheets have the colours of the editor
  const dark =
    ["vscode", "github"].includes(document.body.dataset.previewStyle) &&
    (document.body.classList.contains("vscode-dark") ||
      (document.body.classList.contains("vscode-high-contrast") &&
        !document.body.classList.contains("vscode-high-contrast-light")));

  let mermaid;
  function loadMermaid() {
    mermaid ??= (async () => {
      const [core, elk, zenuml] = await Promise.all([
        import(data.mermaid),
        import(data.elk),
        import(data.zenuml),
      ]);
      core.default.registerLayoutLoaders(elk.default);
      await core.default.registerExternalDiagrams([zenuml.default]);
      core.default.initialize({ startOnLoad: false, theme: dark ? "dark" : "default" });
      return core.default;
    })();
    return mermaid;
  }

  let plantuml;
  function loadPlantuml() {
    plantuml ??= new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = data.viz;
      script.onload = resolve;
      script.onerror = () => reject(new Error(data.texts.load.replace("{0}", data.viz)));
      document.head.append(script);
    }).then(() => import(data.plantuml));
    return plantuml;
  }

  let count = 0;
  async function draw(source, isMermaid) {
    const container = document.createElement("div");
    if (isMermaid) {
      container.className = "mermaid";
      const id = `mermaid-diagram-${count++}`;
      try {
        const engine = await loadMermaid();
        const { svg, bindFunctions } = await engine.render(id, source);
        container.innerHTML = svg;
        bindFunctions?.(container);
      } finally {
        // what it leaves in the page after an error
        document.getElementById(`d${id}`)?.remove();
      }
      return container;
    }
    container.className = "plantuml";
    const engine = await loadPlantuml();
    container.innerHTML = await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(data.texts.timeout)), 30000);
      const done = (then) => (value) => {
        clearTimeout(timer);
        then(value);
      };
      const failed = done((message) => reject(new Error(message)));
      engine.renderToString(source.split("\n"), done(resolve), failed, dark ? { dark } : undefined);
    });
    return container;
  }

  // PlantUML draws one diagram at a time, in a state all share
  let queue = Promise.resolve();
  /// Draws the diagram an image has the source of, in its place; the error, if there is one.
  function drawImage(image) {
    const task = async () => {
      const source = image.getAttribute("src");
      const isMermaid = source.startsWith(MERMAID);
      let container;
      let error;
      try {
        const code = atob(source.slice((isMermaid ? MERMAID : PLANTUML).length));
        const text = new TextDecoder().decode(Uint8Array.from(code, (c) => c.charCodeAt(0)));
        container = await draw(text, isMermaid);
        const svg = container.querySelector("svg");
        if (svg && !isMermaid) {
          // as wide as the page at most, or what the attributes of the image say
          const size = (value) => (/^\d+$/.test(value) ? `${value}px` : value) || "auto";
          const [width, height] = ["width", "height"].map((name) => image.getAttribute(name));
          svg.style.maxWidth = "100%";
          svg.style.height = size(height);
          if (width || height) {
            svg.style.width = size(width);
          }
          // a syntax error is drawn as a diagram
          error = /^PlantUML version .*(Syntax Error\??.*)$/s.exec(svg.textContent)?.[1];
        }
      } catch (e) {
        error = e?.message ?? String(e);
        container = document.createElement("pre");
        container.className = "diagram-error";
        container.textContent = error;
      }
      image.replaceWith(container);
      return error;
    };
    const result = queue.then(task);
    queue = result.catch(() => {});
    return during(result);
  }

  /// Draws what new elements of the page leave to scripts.
  function render(elements) {
    const all = (selector) =>
      elements.flatMap((e) => [
        ...(e.matches(selector) ? [e] : []),
        ...e.querySelectorAll(selector),
      ]);
    all("pre.highlight > code[data-lang]").forEach((code) => highlight(code));
    all(diagrams).forEach((image) => void drawImage(image));
    if (elements.length > 0) {
      typeset(elements);
    }
  }

  // --- Updates ------------------------------------------------------------------------------

  // The scripts change the page: what is compared with a new version is the source each
  // element was made of. A unit is an element that is replaced whole.
  const sources = new WeakMap();
  const units = new WeakSet();
  const pending = new WeakMap();
  const sourceOf = (element) => element.outerHTML.replace(/ data-line="\d+"/g, "");
  const isUnit = (element) =>
    element.matches("p, pre, a, img, svg, object, iframe, video, audio, h1, h2, h3, h4, h5, h6") ||
    [...element.childNodes].some(
      (node) => (node.nodeType === 3 && node.data.trim() !== "") || node.nodeName === "IMG",
    );

  function adopt(element) {
    sources.set(element, sourceOf(element));
    if (isUnit(element)) {
      units.add(element);
    } else {
      [...element.children].forEach(adopt);
    }
  }

  function copyAttributes(from, to) {
    for (const { name } of [...to.attributes]) {
      if (!from.hasAttribute(name) && !(name === "open" && to.matches("details"))) {
        to.removeAttribute(name);
      }
    }
    for (const { name, value } of from.attributes) {
      if (to.getAttribute(name) !== value && !(name === "open" && to.matches("details"))) {
        to.setAttribute(name, value);
      }
    }
  }

  /// An element whose source is the same has the lines of its new version.
  function copyLines(from, to) {
    const lines = (element) => [
      ...(element.hasAttribute("data-line") ? [element] : []),
      ...element.querySelectorAll("[data-line]"),
    ];
    const old = lines(to);
    lines(from).forEach((element, i) => old[i]?.setAttribute("data-line", element.dataset.line));
  }

  /// Replaces a unit. One that only changes by its images or its diagram stays until the new
  /// one is ready, and if it can't be: while a diagram is typed, it often isn't valid.
  function replace(live, next, fresh) {
    const images = [...next.querySelectorAll("img"), ...(next.matches("img") ? [next] : [])];
    const drawn = images.filter((image) => image.matches(diagrams));
    const loaded = images.filter(
      (image) => !/^data:/.test(image.getAttribute("src")) && image.loading !== "lazy",
    );
    const visible = live.querySelector("svg, img") ?? (live.matches("img") ? live : undefined);
    const text = (e) => (drawn.length > 0 ? "" : e.textContent.trim());
    if (visible && drawn.length + loaded.length > 0 && text(live) === text(next)) {
      const token = {};
      pending.set(live, token);
      sources.set(live, sourceOf(next));
      const source = sourceOf(next);
      const ready = Promise.all([
        ...drawn.map(drawImage),
        ...loaded.map((image) => image.decode().then(() => undefined, () => data.texts.stale)),
      ]);
      void during(ready).then((errors) => {
        if (!live.isConnected || pending.get(live) !== token) {
          return;
        }
        const error = errors.find((e) => e !== undefined);
        const shown = visible.nodeName !== "IMG" || visible.naturalWidth > 0;
        if (error !== undefined && shown) {
          live.classList.add("preview-stale");
          live.title = error;
          return;
        }
        copyLines(live, next);
        live.replaceWith(next);
        sources.set(next, source);
        units.add(next);
        if (marked === live) {
          mark(cursor);
        }
      });
      return;
    }
    adopt(next);
    window.MathJax?.typesetClear?.([live]);
    live.replaceWith(next);
    fresh.push(next);
  }

  function patch(live, next, fresh) {
    if (sources.get(live) === sourceOf(next)) {
      copyLines(next, live);
    } else if (units.has(live) || isUnit(next)) {
      replace(live, next, fresh);
    } else {
      copyAttributes(next, live);
      sources.set(live, sourceOf(next));
      patchChildren(live, next, fresh);
    }
  }

  /// Gives an element the children of its new version: those with the same source stay, and
  /// between them the others are paired in their order, if they look alike.
  function patchChildren(parent, next, fresh) {
    const old = [...parent.children];
    const wanted = [...next.children];
    const pairs = new Map();
    const olds = old.map((e) => sources.get(e));
    const news = wanted.map(sourceOf);
    let start = 0;
    while (start < old.length && start < wanted.length && olds[start] === news[start]) {
      pairs.set(wanted[start], old[start]);
      start++;
    }
    let end = 0;
    while (
      end < Math.min(old.length, wanted.length) - start &&
      olds[old.length - 1 - end] === news[wanted.length - 1 - end]
    ) {
      pairs.set(wanted[wanted.length - 1 - end], old[old.length - 1 - end]);
      end++;
    }
    const alike = (a, b) => a.nodeName === b.nodeName && a.classList[0] === b.classList[0];
    let from = start;
    let unpaired = [];
    const pair = (until) => {
      for (const element of unpaired) {
        const at = old.findIndex((e, i) => i >= from && i < until && alike(e, element));
        if (at >= 0) {
          pairs.set(element, old[at]);
          from = at + 1;
        }
      }
      unpaired = [];
    };
    for (let i = start; i < wanted.length - end; i++) {
      const at = olds.findIndex((s, j) => j >= from && j < old.length - end && s === news[i]);
      if (at >= 0) {
        pair(at);
        pairs.set(wanted[i], old[at]);
        from = at + 1;
      } else {
        unpaired.push(wanted[i]);
      }
    }
    pair(old.length - end);

    const staying = new Set(pairs.values());
    old.filter((e) => !staying.has(e)).forEach((e) => {
      window.MathJax?.typesetClear?.([e]);
      e.remove();
    });
    let before = parent.firstElementChild;
    for (const element of wanted) {
      const live = pairs.get(element);
      if (live) {
        before = live.nextElementSibling;
        patch(live, element, fresh);
      } else {
        adopt(element);
        parent.insertBefore(element, before);
        fresh.push(element);
      }
    }
  }

  function update(html, lineCount) {
    const place = hold ? undefined : window.scrollY === 0 ? 0 : lineAt(window.scrollY);
    mark(undefined);
    const next = document.createElement("div");
    next.innerHTML = html;
    const fresh = [];
    data.lineCount = lineCount;
    patchChildren(root, document.importNode(next, true), fresh);
    render(fresh);
    mark(cursor);
    if (place !== undefined) {
      holdLine(place);
    }
  }

  // --- Events -------------------------------------------------------------------------------

  window.addEventListener("message", ({ data: message }) => {
    if (message?.source !== data.source) {
      return;
    }
    if (message.type === "update") {
      update(message.html, message.lineCount);
    } else if (message.type === "select") {
      cursor = message.line;
      mark(cursor);
    } else if (message.type === "scroll") {
      state.line = message.line;
      vscode.setState(state);
      if (hold) {
        holdLine(message.line);
        return;
      }
      // a line that is in view already doesn't move the page, unless it is near the top
      const top = topOf(message.line);
      const y = top - window.scrollY;
      if (message.line <= 0 || y <= window.innerHeight / 4 || y >= window.innerHeight) {
        scrollTo(top);
      }
    }
  });

  /// Goes to a fragment, and the editor with it.
  function goTo(id, place) {
    const target = document.getElementById(id);
    if (!target) {
      return false;
    }
    place(target);
    const line = Number(target.closest("[data-line]")?.dataset.line);
    if (data.scrollEditor && !Number.isNaN(line)) {
      post({ type: "revealLine", line });
    }
    return true;
  }

  document.addEventListener(
    "click",
    (event) => {
      const link = event.target.closest?.("a[href], area[href]");
      const href = link && (link.getAttribute("href") ?? "");
      if (!link || /^(https?|mailto|vscode|vscode-insiders):/i.test(href)) {
        // VS Code opens these
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (href.startsWith("#")) {
        let id = href.slice(1);
        try {
          id = decodeURIComponent(id);
        } catch {
          // as it is
        }
        goTo(id, (target) => {
          quiet(250);
          target.scrollIntoView();
        });
      } else if (!/^[a-z][a-z0-9+.-]+:/i.test(href) || /^file:/i.test(href)) {
        post({ type: "clickLink", href });
      }
    },
    true,
  );

  document.addEventListener("dblclick", (event) => {
    const element = event.target.closest?.("[data-line]");
    if (data.doubleClick && element && !event.target.closest("a")) {
      post({ type: "openLine", line: Number(element.dataset.line) });
    }
  });

  adopt(root);
  if (window.MathJax?.startup) {
    // it typesets the page itself
    void during(Promise.resolve(window.MathJax.startup.promise).catch(() => {}));
  }
  [...root.querySelectorAll("pre.highlight > code[data-lang]")].forEach(highlight);
  [...root.querySelectorAll(diagrams)].forEach((image) => void drawImage(image));
  const at = !again && data.fragment;
  if (!at || !goTo(at, (target) => holdAt(() => (quiet(250), target.scrollIntoView())))) {
    if (typeof state.line === "number") {
      holdLine(state.line);
    }
  }
  window.addEventListener("load", tell);
})();
