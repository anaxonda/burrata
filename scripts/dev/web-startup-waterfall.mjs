#!/usr/bin/env node
// Measures the browser web client's startup waterfall with an artificial per-request latency.
//
//   WEB_DIST=<built dist> BURRATA_TARGET_DIR=<dir with burrata-daemon + examples/seed_local_tracks> \
//     node scripts/dev/web-startup-waterfall.mjs [--latency 130] [--json out.json]
//
// Starts a throwaway daemon on loopback (no audio), pairs a headless Chrome, then loads the page
// cold (empty cache) and warm (reload with the HTTP cache), applying CDP network latency to every
// request. Prints each request in order (start offset, duration, whether it started only after
// another finished: a sequential hop) and the time until the first library row is visible.
// Test tooling only: nothing here is shipped in the product.
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const arg = (name, fallback) => { const i = process.argv.indexOf("--" + name); return i > 0 ? process.argv[i + 1] : fallback; };
const LATENCY = Number(arg("latency", 130));
const T = path.resolve(process.env.BURRATA_TARGET_DIR || path.join(REPO, "src-tauri/target/debug"));
const DIST = path.resolve(process.env.WEB_DIST || path.join(REPO, "dist"));
const PORT = Number(process.env.WEB_WATERFALL_PORT || 18793);
const BASE = `http://127.0.0.1:${PORT}`;
const W = fs.mkdtempSync(path.join(os.tmpdir(), "burrata-waterfall-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const procs = [];
process.on("exit", () => { for (const p of procs) { try { p.kill("SIGTERM"); } catch {} } fs.rmSync(W, { recursive: true, force: true }); });
const chromeBin = process.env.CHROME || ["google-chrome-stable", "chromium"].map((n) => `/usr/bin/${n}`).find((f) => fs.existsSync(f));

const media = path.join(W, "media"); fs.mkdirSync(media);
const args = [];
for (let i = 1; i <= 3; i++) {
  const f = path.join(media, `t${i}.flac`);
  execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-t", "5", f]);
  args.push(`${f}:flac:Wave Artist:Tone ${i}:5`);
}
execFileSync(path.join(T, "examples/seed_local_tracks"), [path.join(W, "data"), ...args]);
const daemon = spawn(path.join(T, "burrata-daemon"), ["--data-dir", path.join(W, "data"), "--listen", `127.0.0.1:${PORT}`, "--no-playback", "--web-ui", DIST], { stdio: "ignore", env: { ...process.env, RUST_MIN_STACK: "16777216" } });
procs.push(daemon);
for (let i = 0; i < 150; i++) { try { if ((await fetch(BASE + "/v1/web/status")).ok) break; } catch {} await sleep(200); }
const out = execFileSync(path.join(T, "burrata-daemon"), ["--data-dir", path.join(W, "data"), "pair"], { encoding: "utf8" });
const code = (out.match(/#pair=([A-Z0-9-]+)/) || out.match(/\b([A-Z0-9]{4}-[A-Z0-9]{4})\b/))[1];

const port = 9470;
procs.push(spawn(chromeBin, ["--headless=new", `--user-data-dir=${path.join(W, "profile")}`, `--remote-debugging-port=${port}`, "--no-first-run", "--disable-gpu", "--mute-audio", "--no-sandbox", "--window-size=1280,800", "about:blank"], { stdio: "ignore" }));
let page;
for (let i = 0; i < 150 && !page; i++) { try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === "page"); } catch {} if (!page) await sleep(200); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let id = 0; const pending = new Map(); let events = [];
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } else if (d.method) events.push({ ...d, at: performance.now() }); };
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (d) => (d.error ? rej(new Error(method + ": " + JSON.stringify(d.error))) : res(d.result))); ws.send(JSON.stringify({ id: i, method, params })); });
const ev = async (expr) => { const r = await send("Runtime.evaluate", { expression: expr, returnByValue: true }); return r.result.value; };
await send("Page.enable"); await send("Network.enable"); await send("Runtime.enable");

// Pair (no latency), then measure.
await send("Page.navigate", { url: `${BASE}/#pair=${code}` });
for (let i = 0; i < 100 && !(await ev(`document.body.innerText.includes("Tone 1")`)); i++) await sleep(250);

async function measure(label, reload) {
  await send("Network.emulateNetworkConditions", { offline: false, latency: LATENCY, downloadThroughput: -1, uploadThroughput: -1 });
  if (!reload) { await send("Network.clearBrowserCache"); }
  events = [];
  const t0 = performance.now();
  await send("Page.navigate", { url: BASE + "/" });
  let paint = null;
  for (let i = 0; i < 400 && paint === null; i++) { if (await ev(`document.body.innerText.includes("Tone 1")`)) paint = performance.now() - t0; else await sleep(25); }
  await sleep(1500);
  const reqs = new Map();
  for (const e of events) {
    const p = e.params;
    if (e.method === "Network.requestWillBeSent") reqs.set(p.requestId, { url: p.request.url.replace(BASE, "") + (p.request.postData ? " " + (JSON.parse(p.request.postData).name ?? "") : ""), method: p.request.method, start: e.at - t0, end: null, cached: false });
    else if (e.method === "Network.requestServedFromCache" && reqs.has(p.requestId)) reqs.get(p.requestId).cached = true;
    else if ((e.method === "Network.loadingFinished" || e.method === "Network.loadingFailed") && reqs.has(p.requestId)) reqs.get(p.requestId).end = e.at - t0;
  }
  const list = [...reqs.values()].sort((a, b) => a.start - b.start);
  console.log(`\n== ${label}  (latency ${LATENCY} ms per request)  first library row visible: ${paint === null ? "never" : Math.round(paint) + " ms"}`);
  let apiCount = 0;
  for (const r of list) {
    const api = r.url.startsWith("/v1/");
    if (api && !r.url.startsWith("/v1/events")) apiCount++;
    const dur = r.end === null ? "open" : `${Math.round(r.end - r.start)}ms`;
    console.log(`${String(Math.round(r.start)).padStart(6)} ms  ${dur.padStart(7)}  ${r.method.padEnd(4)} ${r.url.slice(0, 90)}${r.cached ? "  (cache)" : ""}`);
  }
  const net = list.filter((r) => !r.cached);
  console.log(`requests: ${list.length} (network ${net.length}, api calls ${apiCount})`);
  return { label, paint, requests: list };
}
const results = [await measure("cold cache", false), await measure("warm cache (revisit)", true)];
const jsonOut = arg("json");
if (jsonOut) fs.writeFileSync(jsonOut, JSON.stringify(results, null, 1));
process.exit(0);
