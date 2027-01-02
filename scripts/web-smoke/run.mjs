#!/usr/bin/env node
// Browser smoke test for the daemon web UI (step U7).
//
//   node scripts/web-smoke/run.mjs
//
// Seeds a temp data dir with silent tracks (ffmpeg), starts burrata-daemon on
// loopback with `--web-ui dist --no-playback` (never touches an audio device),
// pairs a headless Chrome/Chromium over CDP (no npm dependency, no browser
// download) and asserts: library lists the tracks, play advances
// audio.currentTime (muted), seek, Next, guest playback and guest read-only,
// speakers disabled/unavailable.
//
// Env: CHROME (browser binary), BURRATA_TARGET_DIR (default target/debug,
// holding burrata-daemon and examples/seed_local_tracks), WEB_SMOKE_PORT,
// WEB_SMOKE_KEEP=1 (keep the temp dir), WEB_SMOKE_HEADFUL_DISPLAY (not used).
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { serverDownloadCase } from "./server-download-case.mjs";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const T = path.resolve(process.env.BURRATA_TARGET_DIR || path.join(REPO, "src-tauri/target/debug"));
const DIST = path.join(REPO, "dist");
const PORT = Number(process.env.WEB_SMOKE_PORT || 18791);
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = path.resolve(process.env.WEB_SMOKE_SHOTS || path.join(os.tmpdir(), "burrata-web-smoke-shots"));
const W = fs.mkdtempSync(path.join(os.tmpdir(), "burrata-web-smoke-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const say = (m) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${m}`);
const procs = [];
const results = [];
function cleanup() {
  for (const p of procs.reverse()) { try { p.kill("SIGTERM"); } catch {} }
  if (!process.env.WEB_SMOKE_KEEP) fs.rmSync(W, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.on("exit", cleanup);
for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => process.exit(1));
const check = (name, ok, detail = "") => { results.push({ name, ok }); say(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  (" + detail + ")" : ""}`); };

function findChrome() {
  const names = ["google-chrome-stable", "google-chrome", "chromium", "chromium-browser", "chrome"];
  const candidates = [process.env.CHROME, ...names].filter(Boolean);
  for (const c of candidates) {
    if (c.includes("/") && fs.existsSync(c)) return c;
    for (const dir of (process.env.PATH || "").split(path.delimiter)) {
      const f = path.join(dir, c);
      if (fs.existsSync(f)) return f;
    }
  }
  throw new Error("no Chrome/Chromium found (set CHROME)");
}
for (const f of [path.join(T, "burrata-daemon"), path.join(T, "examples/seed_local_tracks"), path.join(DIST, "index.html")]) {
  if (!fs.existsSync(f)) throw new Error(`missing ${f} (build the daemon + example and run npm run build first)`);
}
const CHROME = findChrome();

// ---------- fixtures: 40 s of silence-level tones (volume ~0) as FLAC, WAV, FLAC
const media = path.join(W, "media");
fs.mkdirSync(media);
const ff = (args) => execFileSync("ffmpeg", ["-v", "error", "-y", ...args]);
const tone = (file, extra) => ff(["-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-t", "40", ...extra, path.join(media, file)]);
tone("t1.flac", []);
tone("t2.wav", ["-ar", "22050", "-ac", "1"]);
tone("t3.flac", []);
execFileSync(path.join(T, "examples/seed_local_tracks"), [
  path.join(W, "data"),
  `${media}/t1.flac:flac:Smoke Artist:First Tone:40`,
  `${media}/t2.wav:pcm_s16le:Smoke Artist:Second Tone:40`,
  `${media}/t3.flac:flac:Smoke Artist:Third Tone:40`,
  // Library tracks with no file yet, for the "download on the server" case.
  "--allow-manage",
  `--music=${path.join(W, "server-music")}`,
  "--catalog=Fixture Artist:Fixture Album:1:Wanted One",
  "--catalog=Fixture Artist:Fixture Album:2:Wanted Two",
]);
say("seeded 3 tracks in " + W);

// ---------- daemon
const logFd = fs.openSync(path.join(W, "daemon.log"), "w");
const daemon = spawn(path.join(T, "burrata-daemon"), ["--data-dir", path.join(W, "data"), "--listen", `127.0.0.1:${PORT}`, "--no-playback", "--web-ui", DIST], { stdio: ["ignore", logFd, logFd], env: { ...process.env, RUST_MIN_STACK: process.env.RUST_MIN_STACK || "16777216" } });
procs.push(daemon);
let up = false;
for (let i = 0; i < 150 && !up; i++) { try { up = (await fetch(BASE + "/v1/web/status")).ok; } catch {} if (!up) await sleep(200); }
if (!up) { console.error(fs.readFileSync(path.join(W, "daemon.log"), "utf8")); throw new Error("daemon did not start"); }
say("daemon up " + BASE);

const pairCode = (args) => {
  const out = execFileSync(path.join(T, "burrata-daemon"), ["--data-dir", path.join(W, "data"), ...args], { encoding: "utf8" });
  const m = out.match(/#pair=([A-Z0-9-]+)/) || out.match(/\b([A-Z0-9]{4}-[A-Z0-9]{4})\b/);
  if (!m) throw new Error("no pairing code in: " + out);
  return m[1];
};

// ---------- minimal CDP client
let portCounter = 9460;
async function browser(name) {
  const port = portCounter++;
  const chrome = spawn(CHROME, [
    "--headless=new", `--user-data-dir=${path.join(W, "profile-" + name)}`, `--remote-debugging-port=${port}`,
    "--no-first-run", "--no-default-browser-check", "--disable-gpu", "--mute-audio", "--no-sandbox",
    "--autoplay-policy=no-user-gesture-required", "--window-size=1280,800", "about:blank",
  ], { stdio: "ignore" });
  procs.push(chrome);
  let targets = [];
  for (let i = 0; i < 150; i++) {
    try { targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); if (targets.some((t) => t.type === "page")) break; } catch {}
    await sleep(200);
  }
  const page = targets.find((t) => t.type === "page");
  if (!page) throw new Error("no browser page for " + name);
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let id = 0; const pending = new Map();
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } };
  const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (d) => (d.error ? rej(new Error(method + ": " + JSON.stringify(d.error))) : res(d.result))); ws.send(JSON.stringify({ id: i, method, params })); });
  await send("Page.enable"); await send("Runtime.enable");
  const api = {
    send,
    goto: async (url) => { await send("Page.navigate", { url }); await sleep(1200); },
    async eval(expr) { const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 300)); return r.result.value; },
    async waitFor(expr, what, ms = 25000) { const end = Date.now() + ms; while (Date.now() < end) { try { const v = await api.eval(expr); if (v) return v; } catch {} await sleep(250); } throw new Error("timeout waiting for " + what); },
    // A synthetic DOM click is enough here (a real CDP mouse click did not hit the row play button in U4).
    click: (sel) => api.eval(`(()=>{const e=${sel};if(!e)throw new Error('no element');e.click();return true})()`),
    async shot(name) { const r = await send("Page.captureScreenshot", { format: "png" }); fs.mkdirSync(SHOTS, { recursive: true }); fs.writeFileSync(path.join(SHOTS, name + ".png"), Buffer.from(r.data, "base64")); say("shot " + path.join(SHOTS, name + ".png")); },
    diag: () => api.eval("JSON.stringify(window.__burrataWebPlayer.diagnostics())").then(JSON.parse),
    snap: () => api.eval("JSON.stringify((()=>{const s=window.__burrataWebPlayer.snapshot();return {trackId:s.trackId,title:s.track&&s.track.title,position:s.position,queue:s.queue.map(t=>t.title),paused:s.paused}})())").then(JSON.parse),
    seek: (v) => api.eval(`(()=>{const s=document.querySelector('input[aria-label="Playback position"]');s.value=${v};s.dispatchEvent(new Event('input',{bubbles:true}));s.dispatchEvent(new Event('change',{bubbles:true}));return true})()`),
    call: (name, args) => api.eval(`fetch('/v1/call',{method:'POST',credentials:'include',headers:{'content-type':'application/json','x-burrata-request':'1'},body:JSON.stringify({name:${JSON.stringify(name)},arguments:${JSON.stringify(args)}})}).then(r=>r.json()).then(j=>JSON.stringify(j))`).then(JSON.parse),
  };
  return api;
}
const playButton = (title) => `document.querySelector('button[aria-label="Play ${title}"]')`;
async function markCurrent(B) {
  // Exercise the actual footer gesture and wait for the backend to acknowledge
  // this occurrence before testing either a manual skip or a natural ending.
  const button = 'button.play-button[aria-label="Pause"][aria-describedby="playback-pause-marker-description"]';
  await B.waitFor(`!!document.querySelector('${button}')`, "playing track with a pause marker control");
  await B.eval(`document.querySelector('${button}').dispatchEvent(new MouseEvent('contextmenu', {button:2, bubbles:true, cancelable:true}))`);
  const item = `[...document.querySelectorAll('dialog.pause-menu button')].find(b => b.textContent.includes('Pause after this track'))`;
  await B.waitFor(`!!${item}`, "pause menu with Pause after this track");
  await B.click(item);
  await B.waitFor(`(() => {
    const s = window.__burrataWebPlayer.snapshot();
    return s.entryId && s.pauseAfterEntryId === s.entryId && !s.paused && !!document.querySelector('.play-pause-marker');
  })()`, "pause after the current entry");
}
const advancing = async (B, what) => {
  const d0 = await B.diag(); await sleep(2500); const d1 = await B.diag();
  check(`${what}: audio plays and currentTime advances`, !d1.paused && d1.currentTime > d0.currentTime + 1, `${d0.currentTime.toFixed(2)} -> ${d1.currentTime.toFixed(2)}`);
  return d1;
};

try {
  // ============ owner
  const A = await browser("owner");
  await A.goto(`${BASE}/#pair=${pairCode(["pair"])}`);
  await A.waitFor("!!window.__burrataWebPlayer", "web player installed");
  for (const title of ["First Tone", "Second Tone", "Third Tone"]) {
    await A.waitFor(`document.body.innerText.includes(${JSON.stringify(title)})`, "library row " + title);
  }
  check("library lists the 3 seeded tracks", true);

  await A.waitFor(playButton("Third Tone"), "play button", 15000);
  await A.click(playButton("Third Tone"));
  await A.waitFor("window.__burrataWebPlayer.diagnostics().currentTime>1", "playback start", 20000);
  let d = await advancing(A, "owner play (FLAC pass-through)");
  check("audio src is a signed stream URL", /\/v1\/stream\/local%3At3\?dev=.+&exp=\d+&sig=[0-9a-f]{64}/.test(d.src));

  await A.seek(25);
  await sleep(1500);
  d = await A.diag();
  check("seek moves audio.currentTime", d.currentTime > 24 && d.currentTime < 31, `currentTime=${d.currentTime.toFixed(2)}`);

  await markCurrent(A);
  await A.click(`document.querySelector('button[aria-label="Next recording"]')`);
  await A.waitFor("window.__burrataWebPlayer.snapshot().track && window.__burrataWebPlayer.snapshot().track.title!=='Third Tone'", "next track");
  await A.waitFor("window.__burrataWebPlayer.diagnostics().currentTime>1", "next track audio", 20000);
  const sn = await A.snap();
  check("Next advances the queue and plays", sn.title === "Second Tone" && !sn.paused, sn.title);
  check("manual Next clears the skipped marker", await A.eval("window.__burrataWebPlayer.snapshot().pauseAfterEntryId === null"));
  await advancing(A, "after Next");

  // A real ended event from the silent FLAC must leave the successor at its
  // start, even if it was already preloaded. Resume from the footer.
  await A.click(playButton("Third Tone"));
  await A.waitFor("window.__burrataWebPlayer.snapshot().track?.title === 'Third Tone' && window.__burrataWebPlayer.diagnostics().currentTime > 0", "second FLAC start");
  await markCurrent(A);
  await A.seek(37);
  await A.waitFor(`(() => {
    const s = window.__burrataWebPlayer.snapshot();
    return s.track?.title === "Second Tone" && s.paused && s.pauseAfterEntryId === null
      && window.__burrataWebPlayer.diagnostics().paused
      && !!document.querySelector('button.play-button[aria-label="Play"]');
  })()`, "natural end pauses at the next recording");
  await sleep(750);
  const held = await A.snap();
  check("pause after holds the exact successor at the start", held.title === "Second Tone" && held.paused && held.position < 0.1);
  await A.click(`document.querySelector('button.play-button[aria-label="Play"]')`);
  await A.waitFor("window.__burrataWebPlayer.diagnostics().currentTime > 1", "resume after marker");
  check("Play resumes the selected successor", (await A.snap()).title === "Second Tone" && !(await A.diag()).paused);

  const speakers = await A.call("speakers_status", {});
  const res = speakers.structuredContent && speakers.structuredContent.result;
  check("speakers_status reports unavailable with a reason", res && res.available === false && /no audio output device|turned off|disabled|unavailable/i.test(res.reason || ""), JSON.stringify(res));

  // ============ download on the server (fake slskd, connectors off)
  await serverDownloadCase({ B: A, check, say, sleep, W, shot: (n) => A.shot("web-" + n), daemon: path.join(T, "burrata-daemon"), base: BASE });

  // ============ guest
  let G = await browser("guest");
  await G.goto(`${BASE}/#pair=${pairCode(["guest", "create"])}`);
  await G.waitFor("!!window.__burrataWebPlayer", "guest player");
  // Nothing of the host's library is shared until the host says so.
  const listed = async () => { const r = await G.call("ui_list_tracks_page", { view: "library", limit: 5, offset: 0 }); return r.isError ? 0 : r.structuredContent.result.total; };
  check("guest sees nothing before the host shares", (await listed()) === 0);
  const token = JSON.parse(fs.readFileSync(path.join(W, "data", "automation.json"), "utf8")).token;
  const shared = await (await fetch(BASE + "/v1/call", { method: "POST", headers: { authorization: `Bearer ${token}`, "content-type": "application/json" }, body: JSON.stringify({ name: "set_guest_access", arguments: { permissions: { libraryAccess: { savedLibrary: true } } } }) })).json();
  if (shared.isError !== false) throw new Error("sharing failed: " + JSON.stringify(shared).slice(0, 400));
  // The defaults are for new guests: a second browser joins with them.
  G = await browser("guest-shared");
  await G.goto(`${BASE}/#pair=${pairCode(["guest", "create"])}`);
  await G.waitFor("!!window.__burrataWebPlayer", "guest player");
  await G.waitFor(playButton("First Tone"), "guest library", 20000);
  await G.click(playButton("First Tone"));
  await G.waitFor("window.__burrataWebPlayer.diagnostics().currentTime>1", "guest playback", 20000);
  await advancing(G, "guest play");
  const write = await G.call("session_save", { deviceId: "guest-smoke", session: { queue: [], index: 0, position: 0 } });
  check("guest cannot write server state (session_save refused)", write.isError === true, JSON.stringify(write.structuredContent && write.structuredContent.error && write.structuredContent.error.code));
  const take = await G.call("speakers_take", { deviceId: "guest-smoke" });
  check("guest cannot use the server speakers", take.isError === true && take.structuredContent.error.code === "TOKEN_SCOPE_DENIED");
  await markCurrent(G);
  const hostMarker = await G.call("set_pause_after", { entryId: null });
  check("a guest can mark its own browser queue but cannot change the host marker", hostMarker.isError === true && hostMarker.structuredContent?.error?.code === "TOKEN_SCOPE_DENIED");
  const unpaired = await fetch(BASE + "/v1/stream/local:t1");
  check("anonymous stream request is refused", unpaired.status === 401, String(unpaired.status));
} catch (e) {
  console.error(e.stack || e);
  console.error("--- daemon log ---\n" + fs.readFileSync(path.join(W, "daemon.log"), "utf8").slice(-2000));
  process.exitCode = 1;
}
const failed = results.filter((r) => !r.ok);
say(`${results.length - failed.length}/${results.length} checks passed`);
if (failed.length) process.exitCode = 1;
process.exit(process.exitCode || 0);
