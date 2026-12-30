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
      cp.spawn = (_, args) => {
        const profile = args.find(a => a.startsWith("--user-data-dir=")).split("=")[1];
        fs.writeFileSync(profile + "/test", "");
        return { kill() { fs.writeSync(1, "killed"); } };
      };
      syncBuiltinESMExports();
      globalThis.fetch = async () => ({ json: async () => ({}) });
      await import("./scripts/dev/ui-shots.mjs");
      if (process.env.MODE === "error") throw Error("fixture failure");
      if (process.env.MODE !== "success") {
        setInterval(() => {}, 1000);
        process.kill(process.pid, process.env.MODE);
      }
    `], { env: { ...process.env, TMPDIR: root, MODE: mode }, encoding: "utf8", timeout: 3000 });
    expect(child.status, child.stderr).toBe(mode === "success" ? 0 : 1);
    expect(child.stdout.trim()).toBe("killed");
    expect(readdirSync(root)).toEqual(before);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
