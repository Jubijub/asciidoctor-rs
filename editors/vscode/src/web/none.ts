// In place of Node.js's `fs`, `os` and `child_process`, which the features of a computer use.

const none = (): never => {
  throw new Error("this needs VS Code on a computer");
};

export const spawn = none;
export const homedir = (): string => "/";
export const tmpdir = (): string => "/";
export const promises = { mkdir: none, mkdtemp: none, rm: none };
