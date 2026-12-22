// What the language server needs of WASI (`wasi_snapshot_preview1`), over the files in memory.

import { Files, join, normal } from "./files";

const OK = 0;
const BADF = 8;
const EXIST = 20;
const INVAL = 28;
const ISDIR = 31;
const NOENT = 44;
const NOTDIR = 54;

const CHARACTER_DEVICE = 2;
const DIRECTORY = 3;
const REGULAR = 4;

const CREATE = 1;
const ONLY_DIRECTORY = 2;
const EXCLUSIVE = 4;
const TRUNCATE = 8;

interface Open {
  path: string;
  directory: boolean;
  /// The content of a file, and its modification time.
  data: Uint8Array;
  time: number;
  position: number;
}

/// The descriptor of `/`, after the standard ones.
const ROOT = 3;

export class Wasi {
  private memory!: WebAssembly.Memory;
  private readonly open = new Map<number, Open>();
  private next = ROOT + 1;

  constructor(
    private readonly files: Files,
    /// What the server prints: a panic.
    private readonly print: (text: string) => void,
  ) {
    this.open.set(ROOT, this.node("/", true));
  }

  start(instance: WebAssembly.Instance): void {
    this.memory = instance.exports.memory as WebAssembly.Memory;
    (instance.exports._initialize as () => void)();
  }

  private node(path: string, directory: boolean): Open {
    return { path, directory, data: new Uint8Array(), time: 0, position: 0 };
  }

  private get view(): DataView {
    return new DataView(this.memory.buffer);
  }

  private bytes(at: number, length: number): Uint8Array {
    return new Uint8Array(this.memory.buffer, at, length);
  }

  /// The path a call names, from its directory.
  private path(fd: number, at: number, length: number): string {
    const name = new TextDecoder().decode(this.bytes(at, length));
    return normal(join(this.open.get(fd)?.path ?? "/", name));
  }

  /// Writes a `filestat`.
  private stat(at: number, type: number, size: number, time: number): void {
    this.bytes(at, 64).fill(0);
    const view = this.view;
    view.setUint8(at + 16, type);
    view.setBigUint64(at + 24, 1n, true);
    view.setBigUint64(at + 32, BigInt(size), true);
    for (const field of [40, 48, 56]) {
      view.setBigUint64(at + field, BigInt(time) * 1_000_000_000n, true);
    }
  }

  /// The buffers of a read or a write.
  private *vectors(at: number, count: number): Generator<Uint8Array> {
    for (let k = 0; k < count; k++) {
      const view = this.view;
      yield this.bytes(view.getUint32(at + 8 * k, true), view.getUint32(at + 8 * k + 4, true));
    }
  }

  readonly imports: Record<string, (...args: never[]) => number> = {
    random_get: (at: number, length: number) => {
      for (let done = 0; done < length; done += 65536) {
        crypto.getRandomValues(this.bytes(at + done, Math.min(65536, length - done)));
      }
      return OK;
    },
    environ_sizes_get: (count: number, size: number) => {
      this.view.setUint32(count, 0, true);
      this.view.setUint32(size, 0, true);
      return OK;
    },
    environ_get: () => OK,
    clock_time_get: (clock: number, _precision: bigint, at: number) => {
      const milliseconds = clock === 0 ? Date.now() : performance.now();
      this.view.setBigUint64(at, BigInt(Math.round(milliseconds * 1e6)), true);
      return OK;
    },
    proc_exit: (code: number) => {
      throw new Error(`the server exited (${code})`);
    },

    fd_prestat_get: (fd: number, at: number) => {
      if (fd !== ROOT) {
        return BADF;
      }
      this.view.setUint32(at, 0, true);
      this.view.setUint32(at + 4, 1, true);
      return OK;
    },
    fd_prestat_dir_name: (fd: number, at: number) => {
      if (fd !== ROOT) {
        return BADF;
      }
      this.view.setUint8(at, "/".charCodeAt(0));
      return OK;
    },
    fd_fdstat_get: (fd: number, at: number) => {
      const open = this.open.get(fd);
      if (!open && fd > 2) {
        return BADF;
      }
      this.bytes(at, 24).fill(0);
      const type = !open ? CHARACTER_DEVICE : open.directory ? DIRECTORY : REGULAR;
      this.view.setUint8(at, type);
      this.view.setBigUint64(at + 8, 0xffffffffffffffffn, true);
      this.view.setBigUint64(at + 16, 0xffffffffffffffffn, true);
      return OK;
    },
    fd_filestat_get: (fd: number, at: number) => {
      const open = this.open.get(fd);
      if (!open) {
        return BADF;
      }
      this.stat(at, open.directory ? DIRECTORY : REGULAR, open.data.length, open.time);
      return OK;
    },
    fd_close: (fd: number) => (this.open.delete(fd) ? OK : BADF),
    fd_seek: (fd: number, offset: bigint, whence: number, at: number) => {
      const open = this.open.get(fd);
      if (!open) {
        return BADF;
      }
      const from = [0, open.position, open.data.length][whence];
      const position = from + Number(offset);
      if (position < 0) {
        return INVAL;
      }
      open.position = position;
      this.view.setBigUint64(at, BigInt(position), true);
      return OK;
    },
    fd_read: (fd: number, vectors: number, count: number, at: number) => {
      const open = this.open.get(fd);
      if (!open) {
        return BADF;
      }
      if (open.directory) {
        return ISDIR;
      }
      let read = 0;
      for (const buffer of this.vectors(vectors, count)) {
        const part = open.data.subarray(open.position, open.position + buffer.length);
        buffer.set(part);
        open.position += part.length;
        read += part.length;
      }
      this.view.setUint32(at, read, true);
      return OK;
    },
    fd_write: (fd: number, vectors: number, count: number, at: number) => {
      const open = this.open.get(fd);
      if (!open && (fd < 1 || fd > 2)) {
        return BADF;
      }
      let written = 0;
      for (const buffer of this.vectors(vectors, count)) {
        written += buffer.length;
        if (!open) {
          this.print(new TextDecoder().decode(buffer));
          continue;
        }
        const end = open.position + buffer.length;
        if (end > open.data.length) {
          const longer = new Uint8Array(end);
          longer.set(open.data);
          open.data = longer;
        }
        open.data.set(buffer, open.position);
        open.position = end;
        this.files.written.set(open.path, open.data);
      }
      this.view.setUint32(at, written, true);
      return OK;
    },
    fd_readdir: (fd: number, at: number, length: number, cookie: bigint, used: number) => {
      const open = this.open.get(fd);
      if (!open?.directory) {
        return open ? NOTDIR : BADF;
      }
      const names = this.files.list(open.path);
      const buffer = this.bytes(at, length);
      let filled = 0;
      for (let k = Number(cookie); k < names.length && filled < length; k++) {
        const name = new TextEncoder().encode(names[k][0]);
        const entry = new Uint8Array(24 + name.length);
        const view = new DataView(entry.buffer);
        view.setBigUint64(0, BigInt(k + 1), true);
        view.setUint32(16, name.length, true);
        view.setUint8(20, names[k][1] ? DIRECTORY : REGULAR);
        entry.set(name, 24);
        // the last entry may be cut: the server asks for it again, with more room
        const part = entry.subarray(0, length - filled);
        buffer.set(part, filled);
        filled += part.length;
      }
      this.view.setUint32(used, filled, true);
      return OK;
    },

    path_open: (
      fd: number,
      _follow: number,
      at: number,
      length: number,
      flags: number,
      _rights: bigint,
      _inherited: bigint,
      _mode: number,
      result: number,
    ) => {
      const path = this.path(fd, at, length);
      const kind = this.files.kind(path);
      if (kind === "file" && flags & ONLY_DIRECTORY) {
        return NOTDIR;
      }
      if (kind && flags & EXCLUSIVE) {
        return EXIST;
      }
      if (!kind && !(flags & CREATE)) {
        return NOENT;
      }
      const open = this.node(path, kind === "directory");
      if (!kind || flags & TRUNCATE) {
        this.files.written.set(path, open.data);
      } else if (kind === "file") {
        const { data, time } = this.files.read(path);
        open.data = data;
        open.time = time;
      }
      this.open.set(this.next, open);
      this.view.setUint32(result, this.next, true);
      this.next += 1;
      return OK;
    },
    path_filestat_get: (fd: number, _follow: number, at: number, length: number, to: number) => {
      const path = this.path(fd, at, length);
      const kind = this.files.kind(path);
      if (!kind) {
        return NOENT;
      }
      if (kind === "directory") {
        this.stat(to, DIRECTORY, 0, 0);
      } else {
        const { size, time } = this.files.look(path);
        this.stat(to, REGULAR, size, time);
      }
      return OK;
    },
    path_create_directory: (fd: number, at: number, length: number) => {
      const path = this.path(fd, at, length);
      if (this.files.kind(path)) {
        return EXIST;
      }
      this.files.createDirectory(path);
      return OK;
    },
    // there are no symbolic links
    path_readlink: (fd: number, at: number, length: number) =>
      this.files.kind(this.path(fd, at, length)) ? INVAL : NOENT,
  };
}
