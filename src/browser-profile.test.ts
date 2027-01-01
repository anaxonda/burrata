// @ts-expect-error Node types are not part of the app config.
import process from "node:process";
// @ts-expect-error Node types are not part of the app config.
import { spawnSync } from "node:child_process";
// @ts-expect-error Node types are not part of the app config.
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
// @ts-expect-error Node types are not part of the app config.
import { tmpdir } from "node:os";
// @ts-expect-error Node types are not part of the app config.
import { join } from "node:path";
import { expect, it } from "vitest";

it.each(["success", "error", "SIGINT", "SIGTERM", "SIGHUP"])("ui-shots removes only its profile on %s", mode => {
  const root = mkdtempSync(join(tmpdir(), "shots-test-"));
  try {
    mkdtempSync(join(root, "burrata-shots-"));
    const before = readdirSync(root);
    const child = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import cp from "node:child_process";
      import { syncBuiltinESMExports } from "node:module";
      import fs from "node:fs";
      import path from "node:path";
      cp.spawn = (_, args) => {
        const profile = args.find(a => a.startsWith("--user-data-dir=")).slice("--user-data-dir=".length);
        if (path.dirname(profile) !== process.env.TMPDIR) throw Error("profile escaped the fixture directory");
        fs.writeFileSync(profile + "/test", "");
        return { kill() { fs.writeSync(1, "killed"); } };
      };
      syncBuiltinESMExports();
      globalThis.fetch = async () => ({ json: async () => ({}) });
      await import("./scripts/dev/ui-shots.mjs");
      if (process.env.MODE === "error") throw Error("fixture failure");
      if (process.env.MODE !== "success") {
        setInterval(() => {}, 1000);
        // process.kill on Windows terminates the process before Node can run
        // signal and exit handlers. Deliver the event to the real handlers there.
        if (process.platform === "win32") process.emit(process.env.MODE);
        else process.kill(process.pid, process.env.MODE);
      }
    `], { env: { ...process.env, TMPDIR: root, TMP: root, TEMP: root, MODE: mode }, encoding: "utf8", timeout: 3000 });
    expect(child.status, child.stderr).toBe(mode === "success" ? 0 : 1);
    expect(child.stdout.trim()).toBe("killed");
    expect(readdirSync(root)).toEqual(before);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
