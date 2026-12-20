#!/usr/bin/env node
// Screenshots + main-thread cost of the playback bar and the full-screen beat grid (src/__desk-harness__/seek.html).
//   node scripts/dev/seek-audit.mjs --url http://127.0.0.1:14310 --out DIR --tag before [--perf-secs 4]
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const URL_BASE = arg("url", "http://127.0.0.1:14310"), OUT = path.resolve(arg("out", "seek-audit")), TAG = arg("tag", "run"), SECS = Number(arg("perf-secs", 4));
const sleep = ms => new Promise(r => setTimeout(r, ms));
fs.mkdirSync(OUT, { recursive: true });
const VPS = [[1440, 900], [390, 844]];
const scenes = [
  { name: "playbar", q: "c=bar" },
  { name: "playbar-tint", q: "c=bar&tint=red" },
  { name: "grid-12s", q: "c=grid&z=12&tint=teal" },
  { name: "grid-whole", q: "c=grid&z=whole&tint=teal" },
  { name: "grid-12s-red", q: "c=grid&z=12&tint=red" },
];
const metric = (m, n) => m.metrics.find(x => x.name === n)?.value ?? 0;
const results = [];
for (const theme of ["dark", "light"]) for (const [w, h] of VPS) for (const sc of scenes) {
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 }, theme);
  try {
    await p.goto(`${URL_BASE}/src/__desk-harness__/seek.html?${sc.q}${theme === "light" ? "&light=1" : ""}`);
    await sleep(800);
    await p.shot(path.join(OUT, `${TAG}-${sc.name}-${w}x${h}-${theme}.png`));
    if (theme === "dark") {
      await p.s("Page.navigate", { url: `${URL_BASE}/src/__desk-harness__/seek.html?${sc.q}&play=1` }); await sleep(1500);
      await p.s("Performance.enable");
      const a = await p.s("Performance.getMetrics"); await sleep(SECS * 1000); const b = await p.s("Performance.getMetrics");
      const d = n => (metric(b, n) - metric(a, n)) * 1000;
      results.push({ scene: sc.name, vp: `${w}x${h}`, taskMsPerSec: +(d("TaskDuration") / SECS).toFixed(2), scriptMsPerSec: +(d("ScriptDuration") / SECS).toFixed(2), layoutMsPerSec: +(d("LayoutDuration") / SECS).toFixed(2), styleMsPerSec: +(d("RecalcStyleDuration") / SECS).toFixed(2) });
    }
  } finally { await p.close(); }
}
fs.writeFileSync(path.join(OUT, `${TAG}-perf.json`), JSON.stringify(results, null, 1));
console.table(results);
process.exit(0);
