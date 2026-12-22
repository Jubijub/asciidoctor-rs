// Looks into the previews from the tests: VS Code runs with a debugging port, through which
// the webviews can be asked to evaluate a script, and the window for a screenshot.

interface Target {
  type: string;
  url: string;
  webSocketDebuggerUrl: string;
}

// Node's own since version 22; @types/node 20 doesn't have it
declare const WebSocket: any;

async function targets(): Promise<Target[]> {
  const port = process.env.ASCIIDOCRS_DEBUG_PORT;
  return (await fetch(`http://127.0.0.1:${port}/json/list`)).json() as Promise<Target[]>;
}

function send(target: Target, method: string, params: object): Promise<any> {
  return new Promise((resolve, reject) => {
    const socket = new WebSocket(target.webSocketDebuggerUrl);
    socket.onerror = () => reject(new Error("no connection to the webview"));
    socket.onopen = () => socket.send(JSON.stringify({ id: 1, method, params }));
    socket.onmessage = (event: { data: string }) => {
      const message = JSON.parse(event.data);
      if (message.id === 1) {
        socket.close();
        if (message.error) {
          reject(new Error(message.error.message));
        } else {
          resolve(message.result);
        }
      }
    };
  });
}

/// The value of an expression in the preview of a document (`document` and `window` are those
/// of its page); undefined without such a preview.
export async function inPreview<T>(name: string, expression: string): Promise<T | undefined> {
  const script = `(() => {
    const window = document.getElementById("active-frame")?.contentWindow;
    return ((window, document) => {
      const data = document?.getElementById("preview-data")?.dataset.preview;
      if (!data || !JSON.parse(data).source.endsWith(${JSON.stringify(name)})) return undefined;
      return (${expression});
    })(window, window?.document);
  })()`;
  for (const target of await targets()) {
    if (target.type === "iframe" && target.url.startsWith("vscode-webview://")) {
      const { result, exceptionDetails } = await send(target, "Runtime.evaluate", {
        expression: script,
        returnByValue: true,
        awaitPromise: true,
      });
      if (exceptionDetails) {
        throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      }
      if (result.value !== undefined) {
        return result.value as T;
      }
    }
  }
  return undefined;
}

export async function screenshot(): Promise<Buffer> {
  const window = (await targets()).find((t) => t.type === "page")!;
  const { data } = await send(window, "Page.captureScreenshot", { format: "png" });
  return Buffer.from(data, "base64");
}
