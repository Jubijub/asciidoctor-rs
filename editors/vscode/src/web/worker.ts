// The language server in a web worker: `asciidocrs-lsp` as WebAssembly. The client's messages
// come through the worker's own port (what `vscode-languageclient/browser` uses), the files of
// the workspace through another, which the first message brings.

import { Files, Loaded } from "./files";
import { Wasi } from "./wasi";

declare const self: DedicatedWorkerGlobalScope;

/// The first message of the extension.
export interface Start {
  server: Uint8Array;
  /// The folders of the workspace, as paths.
  roots: string[];
  port: MessagePort;
}

/// What the worker asks of the extension: to load files, or to write them.
export type Request =
  | { id: number; load: string }
  | { id: number; write: string; data: Uint8Array };
/// What the extension tells: an answer, or that a file changed.
export type Reply =
  | { id: number; loaded?: Loaded; error?: string }
  | { change: string }
  | { root: string };

interface Message {
  jsonrpc?: string;
  id?: number | string;
  method?: string;
  params?: {
    textDocument?: { uri: string; text?: string };
    contentChanges?: { text: string }[];
  };
}

interface Server {
  memory: WebAssembly.Memory;
  room(length: number): number;
  answer(message: number, length: number): number;
  answers(): number;
}

const files = new Files();
let port: MessagePort;
let module: WebAssembly.Module;
let server: Server;

const waiting = new Map<number, (reply: { loaded?: Loaded; error?: string }) => void>();
let requests = 0;

type Ask = { load: string } | { write: string; data: Uint8Array };
const ask = (request: Ask) =>
  new Promise<{ loaded?: Loaded; error?: string }>((resolve) => {
    const id = ++requests;
    waiting.set(id, resolve);
    port.postMessage({ id, ...request });
  });

async function instantiate(): Promise<void> {
  const wasi = new Wasi(files, (text) => console.error(text));
  const instance = await WebAssembly.instantiate(module, { wasi_snapshot_preview1: wasi.imports });
  wasi.start(instance);
  server = instance.exports as unknown as Server;
}

/// Gives the server a message; its answers.
function give(message: Message): Message[] {
  const bytes = new TextEncoder().encode(JSON.stringify(message));
  const at = server.room(bytes.length);
  new Uint8Array(server.memory.buffer, at, bytes.length).set(bytes);
  const length = server.answer(at, bytes.length);
  const answers = new Uint8Array(server.memory.buffer, server.answers(), length);
  return JSON.parse(new TextDecoder().decode(answers));
}

/// The message that started the server, and those that give it the open documents: to start it
/// again after a crash.
let first: Message | undefined;
const open = new Map<string, Message>();

function remember(message: Message): void {
  const document = message.params?.textDocument;
  if (message.method === "initialize") {
    first = message;
  } else if (message.method === "textDocument/didOpen" && document) {
    open.set(document.uri, message);
  } else if (message.method === "textDocument/didChange" && document) {
    const text = message.params?.contentChanges?.at(-1)?.text;
    const params = open.get(document.uri)?.params;
    if (params?.textDocument && text !== undefined) {
      params.textDocument.text = text;
    }
  } else if (message.method === "textDocument/didClose" && document) {
    open.delete(document.uri);
  }
}

/// Handles a message: again each time the server missed files, once they are there.
async function handle(message: Message): Promise<void> {
  remember(message);
  let answers: Message[];
  try {
    for (;;) {
      files.misses.clear();
      files.written.clear();
      answers = give(message);
      if (files.misses.size === 0) {
        break;
      }
      const missed = [...files.misses];
      const loaded = await Promise.all(missed.map((path) => ask({ load: path })));
      missed.forEach((path, k) => files.put(path, loaded[k].loaded ?? {}));
      give({ method: "asciidocrs/forget" });
    }
    for (const [path, data] of [...files.written]) {
      const { error } = await ask({ write: path, data });
      files.change(path);
      if (error) {
        throw new Error(error);
      }
    }
  } catch (error) {
    if (error instanceof WebAssembly.RuntimeError || error instanceof RangeError) {
      // a panic, or a document nested too deep: nothing of the instance can be used anymore
      await instantiate();
      for (const again of [first, ...open.values()]) {
        if (again && again !== message) {
          give(again);
        }
      }
    }
    answers =
      message.id === undefined
        ? []
        : [{ id: message.id, error: { code: -32603, message: String(error) } } as Message];
  }
  files.written.clear();
  for (const answer of answers) {
    self.postMessage({ jsonrpc: "2.0", ...answer });
  }
}

// one message at a time, in order; those that come before the server is there wait for it
let last: Promise<void> = new Promise((resolve, reject) => {
  self.onmessage = (event: MessageEvent<Start>) => {
    const { server: bytes, roots } = event.data;
    port = event.data.port;
    roots.forEach((path) => files.root(path));
    port.onmessage = ({ data: reply }: MessageEvent<Reply>) => {
      if ("change" in reply) {
        const { change } = reply;
        last = last.then(() => files.change(change));
      } else if ("root" in reply) {
        const { root } = reply;
        last = last.then(() => files.root(root));
      } else {
        waiting.get(reply.id)?.(reply);
        waiting.delete(reply.id);
      }
    };
    self.onmessage = (next: MessageEvent<Message>) => {
      last = last.then(() => handle(next.data));
    };
    WebAssembly.compile(bytes as BufferSource)
      .then((compiled) => {
        module = compiled;
        return instantiate();
      })
      .then(resolve, reject);
  };
});
