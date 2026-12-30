import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export function browserProfile(prefix) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  const children = [];
  process.once("exit", () => {
    for (const child of children) {
      try { child.kill("SIGKILL"); } catch {}
    }
    // Chromium may still be finishing a write when the directory is removed.
    fs.rmSync(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
  });
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
    process.on(signal, () => process.exit(1));
  }
  return { directory, children };
}
