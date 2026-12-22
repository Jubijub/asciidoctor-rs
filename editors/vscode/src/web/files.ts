// The files the language server sees in the browser: those of the workspace, in memory. What
// it looks at and isn't there yet is a miss: the worker loads it, and asks the server again.

export interface Loaded {
  /// The names in a directory, and whether each is a directory; none for a file.
  names?: [string, boolean][];
  data?: Uint8Array;
}

interface Directory {
  names: Map<string, boolean>;
  /// Whether its names are all there.
  whole: boolean;
}

interface Content {
  data: Uint8Array;
  /// Its modification time: the server keeps what it read of a file until this changes.
  time: number;
}

export const parent = (path: string) => path.slice(0, path.lastIndexOf("/")) || "/";
const base = (path: string) => path.slice(path.lastIndexOf("/") + 1);
export const join = (directory: string, name: string) =>
  directory === "/" ? `/${name}` : `${directory}/${name}`;

/// An absolute path without `.`, `..` and doubled slashes.
export function normal(path: string): string {
  const parts: string[] = [];
  for (const part of path.split("/")) {
    if (part === "..") {
      parts.pop();
    } else if (part !== "" && part !== ".") {
      parts.push(part);
    }
  }
  return `/${parts.join("/")}`;
}

export class Files {
  private readonly directories = new Map<string, Directory>([
    ["/", { names: new Map(), whole: true }],
  ]);
  private readonly contents = new Map<string, Content>();
  private clock = 1;
  /// The paths looked at that have to be loaded.
  readonly misses = new Set<string>();
  /// What the server wrote.
  readonly written = new Map<string, Uint8Array>();

  /// Makes a directory known, with those above it: these show no more than the way to it (a
  /// folder of the workspace may be all that can be read).
  root(path: string): void {
    if (path === "/") {
      this.directories.get("/")!.whole = false;
      return;
    }
    for (let at = path; at !== "/"; at = parent(at)) {
      const above = this.directories.get(parent(at)) ?? { names: new Map(), whole: true };
      above.names.set(base(at), true);
      this.directories.set(parent(at), above);
      if (!this.directories.has(at)) {
        this.directories.set(at, { names: new Map(), whole: at !== path });
      }
    }
  }

  /// Whether a path is a directory or a file; undefined if there is nothing there, or if it
  /// isn't known yet (a miss).
  kind(path: string): "directory" | "file" | undefined {
    if (path === "/") {
      return "directory";
    }
    if (this.written.has(path)) {
      return "file";
    }
    const above = parent(path);
    if (this.kind(above) !== "directory") {
      return undefined;
    }
    const directory = this.directory(above);
    const found = directory.names.get(base(path));
    if (found === undefined) {
      if (!directory.whole) {
        this.misses.add(above);
      }
      return undefined;
    }
    return found ? "directory" : "file";
  }

  private directory(path: string): Directory {
    let directory = this.directories.get(path);
    if (!directory) {
      directory = { names: new Map(), whole: false };
      this.directories.set(path, directory);
    }
    return directory;
  }

  /// The names in a directory.
  list(path: string): [string, boolean][] {
    const directory = this.directory(path);
    if (!directory.whole) {
      this.misses.add(path);
    }
    return [...directory.names];
  }

  /// The content of a file: empty when it isn't loaded.
  read(path: string): Content {
    const written = this.written.get(path);
    if (written) {
      return { data: written, time: this.clock };
    }
    const content = this.contents.get(path);
    if (!content) {
      this.misses.add(path);
      return { data: new Uint8Array(), time: 0 };
    }
    return content;
  }

  /// The size and the time of a file, as far as they are known: whether it exists doesn't take
  /// its content (an image's).
  look(path: string): { size: number; time: number } {
    const content = this.contents.get(path);
    const data = this.written.get(path) ?? content?.data;
    return { size: data?.length ?? 0, time: content?.time ?? 0 };
  }

  createDirectory(path: string): void {
    this.directory(parent(path)).names.set(base(path), true);
    this.directory(path).whole = true;
  }

  /// Puts what was loaded for a miss; what can't be loaded is empty.
  put(path: string, loaded: Loaded): void {
    if (this.directories.has(path)) {
      const directory = this.directories.get(path)!;
      directory.whole = true;
      directory.names.clear();
      for (const [name, isDirectory] of loaded.names ?? []) {
        directory.names.set(name, isDirectory);
      }
    } else {
      this.contents.set(path, { data: loaded.data ?? new Uint8Array(), time: ++this.clock });
    }
  }

  isDirectory(path: string): boolean {
    return this.directories.has(path);
  }

  /// Forgets a file or a directory that changed, appeared or went, with what is in it.
  change(path: string): void {
    const above = this.directories.get(parent(path));
    if (above) {
      above.whole = false;
    }
    for (const known of [this.contents, this.directories]) {
      for (const each of known.keys()) {
        if (each === path || each.startsWith(`${path}/`)) {
          known.delete(each);
        }
      }
    }
  }
}
