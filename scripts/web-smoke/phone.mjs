#!/usr/bin/env node
// Phone-layout browser pass for the daemon web UI.
//
//   node scripts/web-smoke/phone.mjs
//
// Seeds a temp data dir with silent tracks, starts burrata-daemon on loopback
// (--no-playback, never touches an audio device or the user's data), opens a
// headless Chromium with phone emulation (393x851, touch) and walks the phone
// layout: tab bar, mini-player, Now Playing sheet, queue sheet, sort/filter
// sheet, swipe/long-press gestures and the back gesture. Also takes a 1440x900
// desktop shot. Screenshots go to PHONE_SHOTS (default: a temp dir, printed).
//
// Env: CHROME, BURRATA_TARGET_DIR (daemon + examples/seed_local_tracks),
// PHONE_DIST (built web UI, default ./dist), PHONE_SHOTS, WEB_SMOKE_PORT.
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { serverDownloadCase } from "./server-download-case.mjs";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const T = path.resolve(process.env.BURRATA_TARGET_DIR || path.join(REPO, "src-tauri/target/debug"));
const DIST = path.resolve(process.env.PHONE_DIST || path.join(REPO, "dist"));
const SHOTS = path.resolve(process.env.PHONE_SHOTS || fs.mkdtempSync(path.join(os.tmpdir(), "burrata-phone-shots-")));
const DAEMON = process.env.BURRATA_DAEMON || path.join(T, "burrata-daemon");
const PORT = Number(process.env.WEB_SMOKE_PORT || 18793);
const BASE = `http://127.0.0.1:${PORT}`;
const W = fs.mkdtempSync(path.join(os.tmpdir(), "burrata-phone-smoke-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const say = (m) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${m}`);
const procs = [];
const results = [];
fs.mkdirSync(SHOTS, { recursive: true });
function cleanup() {
  for (const p of procs.reverse()) { try { p.kill("SIGTERM"); } catch {} }
  if (!process.env.WEB_SMOKE_KEEP) fs.rmSync(W, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
process.on("exit", cleanup);
for (const sig of ["SIGINT", "SIGTERM"]) process.on(sig, () => process.exit(1));
const check = (name, ok, detail = "") => { results.push({ name, ok }); say(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  (" + detail + ")" : ""}`); };

function findChrome() {
  for (const c of [process.env.CHROME, "chromium", "google-chrome-stable", "google-chrome", "chromium-browser"].filter(Boolean)) {
    if (c.includes("/") && fs.existsSync(c)) return c;
    for (const dir of (process.env.PATH || "").split(path.delimiter)) { const f = path.join(dir, c); if (fs.existsSync(f)) return f; }
  }
  throw new Error("no Chrome/Chromium found (set CHROME)");
}
const SEED = path.join(T, "examples/seed_local_tracks");
const HAVE_SEED = fs.existsSync(SEED);
for (const f of [DAEMON, path.join(DIST, "index.html")]) if (!fs.existsSync(f)) throw new Error(`missing ${f}`);
if (!HAVE_SEED) say(`no ${SEED}: running with an empty library`);
const CHROME = findChrome();

const media = path.join(W, "media");
fs.mkdirSync(media);
const TRACKS = [
  ["Night Drive", "Aurora Vale"], ["Glass Harbour", "Aurora Vale"], ["Paper Moons", "Aurora Vale"],
  ["Slow Bloom", "Hollow Pines"], ["Static Garden", "Hollow Pines"], ["Low Tide Letters", "Hollow Pines"],
];
const specs = !HAVE_SEED ? [] : TRACKS.map(([title, artist], i) => {
  const f = path.join(media, `t${i + 1}.flac`);
  execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-t", "90", f]);
  return `${f}:flac:${artist}:${title}:90`;
});
if (HAVE_SEED) execFileSync(SEED, [path.join(W, "data"), ...specs, "--allow-manage", `--music=${path.join(W, "server-music")}`, "--catalog=Fixture Artist:Fixture Album:1:Wanted One", "--catalog=Fixture Artist:Fixture Album:2:Wanted Two"]);
const logFd = fs.openSync(path.join(W, "daemon.log"), "w");
const daemon = spawn(DAEMON, ["--data-dir", path.join(W, "data"), "--listen", `127.0.0.1:${PORT}`, "--no-playback", "--web-ui", DIST], { stdio: ["ignore", logFd, logFd], env: { ...process.env, RUST_MIN_STACK: process.env.RUST_MIN_STACK || "16777216" } });
procs.push(daemon);
let up = false;
for (let i = 0; i < 150 && !up; i++) { try { up = (await fetch(BASE + "/v1/web/status")).ok; } catch {} if (!up) await sleep(200); }
if (!up) throw new Error("daemon did not start\n" + fs.readFileSync(path.join(W, "daemon.log"), "utf8"));
const pairCode = () => {
  const out = execFileSync(DAEMON, ["--data-dir", path.join(W, "data"), "pair"], { encoding: "utf8" });
  const m = out.match(/#pair=([A-Z0-9-]+)/) || out.match(/\b([A-Z0-9]{4}-[A-Z0-9]{4})\b/);
  if (!m) throw new Error("no pairing code in: " + out);
  return m[1];
};

async function browser(name, port, size) {
  const chrome = spawn(CHROME, ["--headless=new", `--user-data-dir=${path.join(W, "profile-" + name)}`, `--remote-debugging-port=${port}`,
    "--no-first-run", "--disable-gpu", "--mute-audio", "--no-sandbox", "--autoplay-policy=no-user-gesture-required", `--window-size=${size.width},${size.height}`, "about:blank"], { stdio: "ignore" });
  procs.push(chrome);
  let targets = [];
  for (let i = 0; i < 150; i++) { try { targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); if (targets.some((t) => t.type === "page")) break; } catch {} await sleep(200); }
  const page = targets.find((t) => t.type === "page");
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let id = 0; const pending = new Map();
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } };
  const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (d) => (d.error ? rej(new Error(method + ": " + JSON.stringify(d.error))) : res(d.result))); ws.send(JSON.stringify({ id: i, method, params })); });
  await send("Page.enable"); await send("Runtime.enable");
  const api = {
    send,
    async emulate({ width, height, touch }) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: touch ? 2.75 : 1, mobile: Boolean(touch), screenWidth: width, screenHeight: height });
      await send("Emulation.setTouchEmulationEnabled", touch ? { enabled: true, maxTouchPoints: 5 } : { enabled: false });
      if (touch) await send("Emulation.setEmitTouchEventsForMouse", { enabled: false });
    },
    goto: async (url) => { await send("Page.navigate", { url }); await sleep(1500); },
    async eval(expr) { const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 400)); return r.result.value; },
    async waitFor(expr, what, ms = 20000) { const end = Date.now() + ms; while (Date.now() < end) { try { const v = await api.eval(expr); if (v) return v; } catch {} await sleep(200); } throw new Error("timeout waiting for " + what); },
    async shot(name) { const r = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(SHOTS, name + ".png"), Buffer.from(r.data, "base64")); say("shot " + name); },
    // Centre of an element (CSS px), by selector.
    async rect(sel) { const r = await api.eval(`(()=>{const e=document.querySelector(${JSON.stringify(sel)});if(!e)return null;const b=e.getBoundingClientRect();return {x:b.x,y:b.y,w:b.width,h:b.height}})()`); if (!r) throw new Error("no element " + sel); return r; },
    async touch(type, x, y) { await send("Input.dispatchTouchEvent", { type, touchPoints: type === "touchEnd" ? [] : [{ x, y, id: 1 }] }); },
    async tap(sel) { const r = await api.rect(sel); const x = r.x + r.w / 2, y = r.y + r.h / 2; await api.touch("touchStart", x, y); await sleep(60); await api.touch("touchEnd", x, y); await sleep(250); },
    async mouseClick(sel) { const r = await api.rect(sel); const x = r.x + r.w / 2, y = r.y + r.h / 2; await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y }); await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 }); await sleep(60); await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 }); await sleep(250); },
    async swipe(x0, y0, x1, y1, steps = 8, dt = 16) {
      await api.touch("touchStart", x0, y0);
      for (let i = 1; i <= steps; i++) { await sleep(dt); await api.touch("touchMove", x0 + ((x1 - x0) * i) / steps, y0 + ((y1 - y0) * i) / steps); }
      await api.touch("touchEnd", x1, y1); await sleep(350);
    },
    async longPress(sel, ms = 650) { const r = await api.rect(sel); const x = r.x + r.w / 2, y = r.y + r.h / 2; await api.touch("touchStart", x, y); await sleep(ms); await api.touch("touchEnd", x, y); await sleep(300); },
    async swipeOn(sel, dx) { const r = await api.rect(sel); const y = r.y + r.h / 2; const x0 = dx > 0 ? r.x + r.w * 0.3 : r.x + r.w * 0.7; await api.swipe(x0, y, x0 + dx, y); },
    async key(key) { await send("Input.dispatchKeyEvent", { type: "keyDown", key, code: key, windowsVirtualKeyCode: key === "Escape" ? 27 : 0 }); await send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key }); await sleep(300); },
    call: (name, args) => api.eval(`fetch('/v1/call',{method:'POST',credentials:'include',headers:{'content-type':'application/json','x-burrata-request':'1'},body:JSON.stringify({name:${JSON.stringify(name)},arguments:${JSON.stringify(args)}})}).then(r=>r.json()).then(j=>JSON.stringify(j))`).then(JSON.parse),
    click: (sel) => api.eval(`(()=>{const e=${sel};if(!e)throw new Error('no element');e.click();return true})()`),
    back: () => api.eval("history.back()").then(() => sleep(400)),
    snap: () => api.eval("JSON.stringify((()=>{const s=window.__burrataWebPlayer.snapshot();return {trackId:s.trackId,title:s.track&&s.track.title,position:s.position,queue:s.queue.map(t=>t.title),paused:s.paused}})())").then(JSON.parse),
  };
  return api;
}

// Phone walk-through with assertions (needs the seeded tracks). PHONE_SCENARIO replaces it for ad-hoc experiments.
async function phoneWalk({ P, check, sleep }) {
  const tab = (n) => `.phone-tab[aria-label="${n}"]`;
  const hlen = () => P.eval("history.length");
  // The Library home covers the list and leaves it unrendered: open Tracks first.
  check("the Library home renders no track rows under it", await P.eval(`document.querySelectorAll('li[data-track-index]').length`) === 0);
  await P.eval(`[...document.querySelectorAll('.phone-library-home button')].find(b=>/Tracks/.test(b.textContent)).click()`);
  await P.waitFor(`document.querySelectorAll('li[data-track-index]').length>=6`, "rows");
  await sleep(500);
  const mini0 = await P.eval(`document.querySelector('footer.player').getBoundingClientRect().height`);
  check("mini-player is compact (<=80px)", mini0 <= 80, String(mini0));
  const tabs = await P.eval(`[...document.querySelectorAll('.phone-tab')].map(b=>{const r=b.getBoundingClientRect();return [r.width,r.height]})`);
  check("3 tabs, each >=48px", tabs.length === 3 && tabs.every(([w,h]) => w >= 48 && h >= 48), JSON.stringify(tabs));
  // A tap never moves the row: no transform at rest, the title stays at the same x (also while it becomes the playing row).
  const rowBox = () => P.eval(`(()=>{const li=document.querySelector('li[data-track-index="2"]');const t=li.querySelector('.track-title, strong, .row-title');return JSON.stringify({transform:getComputedStyle(li).transform,x:Math.round(li.getBoundingClientRect().x*10)/10,title:t&&Math.round(t.getBoundingClientRect().x*10)/10})})()`);
  const rowBefore = JSON.parse(await rowBox());
  await P.tap('li[data-track-index="2"]');
  const rowSamples = [];
  for (let i = 0; i < 8; i++) { rowSamples.push(JSON.parse(await rowBox())); await sleep(120); }
  check("tapping a row causes no horizontal movement", rowBefore.transform === "none" && rowSamples.every((r) => r.transform === "none" && r.x === rowBefore.x && r.title === rowBefore.title), JSON.stringify([rowBefore, rowSamples.find((r) => r.transform !== "none" || r.x !== rowBefore.x || r.title !== rowBefore.title) ?? "steady"]));
  // The same with a mouse click in the narrow desktop window (no touch emulation).
  await P.emulate({ width: 570, height: 900, touch: false }); await sleep(700);
  const mouseBox = (i) => P.eval(`(()=>{const li=document.querySelector('li[data-track-index="${i}"]');if(!li)return "null";const t=li.querySelector('.track-title, strong, .row-title');return JSON.stringify({transform:getComputedStyle(li).transform,x:Math.round(li.getBoundingClientRect().x*10)/10,title:t&&Math.round(t.getBoundingClientRect().x*10)/10})})()`);
  const mouseBefore = JSON.parse(await mouseBox(3));
  await P.mouseClick('li[data-track-index="3"]');
  const mouseSamples = [];
  for (let i = 0; i < 8; i++) { mouseSamples.push(JSON.parse(await mouseBox(3))); await sleep(120); }
  check("clicking a row with a mouse causes no horizontal movement", mouseBefore.transform === "none" && mouseSamples.every((r) => r.transform === "none" && r.x === mouseBefore.x && r.title === mouseBefore.title), JSON.stringify([mouseBefore, mouseSamples.find((r) => r.transform !== "none" || r.x !== mouseBefore.x || r.title !== mouseBefore.title) ?? "steady"]));
  await P.emulate({ width: 412, height: 915, touch: true }); await sleep(700);
  // play a row by tapping it
  await P.tap('li[data-track-index="2"]');
  await P.waitFor(`window.__burrataWebPlayer.diagnostics().currentTime>0.5`, "playback", 20000);
  await sleep(500); await P.shot("03-mini-player");
  check("mini-player shows the playing title", await P.eval(`document.querySelector('footer.player .player-track-title').textContent.trim().length>0`));
  // open Now Playing by tapping the mini-player
  const h0 = await hlen();
  await P.tap('footer.player .now-playing-open'); await sleep(600);
  check("tapping the mini-player opens Now Playing", await P.eval(`!!document.querySelector('.now-playing-view')`));
  await P.shot("04-now-playing");
  check("Now Playing pushed a history entry", (await hlen()) === h0 + 1);
  check("play/pause is an SVG icon, not a font glyph", await P.eval(`!!document.querySelector('footer.player .play-button .play-button-icon svg')&&!/[\u2161\u25B6]/.test(document.querySelector('footer.player .play-button').textContent)`));
  // Layout: artwork, title, artist, seek bar, transport, secondary row stack without overlapping, at three phone sizes.
  const npLayout = () => P.eval(`(()=>{const r=(s)=>{const e=document.querySelector(s);if(!e)return null;const b=e.getBoundingClientRect();return {t:b.top,b:b.bottom,l:b.left,r:b.right,w:b.width,h:b.height}};
    const art=r('.now-playing-view .hero-art'),title=r('footer.player .player-track-title'),artist=r('footer.player .player-track-artist'),seek=r('footer.player .player-scrubber'),tr=r('footer.player .player-transport'),play=r('footer.player .play-button'),sec=r('footer.player .player-right'),a=document.querySelector('footer.player .player-track-artist');
    return {art,title,artist,seek,tr,play,sec,vw:innerWidth,vh:innerHeight,artistClipped:a?a.scrollHeight>a.clientHeight+1:null,hscroll:document.documentElement.scrollWidth>innerWidth}})()`);
  const npCheck = async (label) => {
    const L = await npLayout();
    const order = [L.art, L.title, L.artist, L.seek, L.tr, L.sec];
    const stacked = order.every((e, i) => e && (i === 0 || order[i - 1].b <= e.t + 0.5));
    check(`Now Playing ${label}: artwork, title, artist, seek, transport, secondary stack without overlap`, stacked, JSON.stringify(order.map((e) => e && [Math.round(e.t), Math.round(e.b)])));
    check(`Now Playing ${label}: artwork is square and fits the width`, Math.abs(L.art.w - L.art.h) < 2 && L.art.l >= 0 && L.art.r <= L.vw, `${L.art.w}x${L.art.h}`);
    check(`Now Playing ${label}: artist line not clipped, nothing leaves the screen`, !L.artistClipped && L.sec.b <= L.vh + 0.5 && !L.hscroll);
    check(`Now Playing ${label}: no big empty gap between artwork and controls (<=90px)`, L.title.t - L.art.b <= 90, String(Math.round(L.title.t - L.art.b)));
  };
  await npCheck("393x851");
  for (const [w, hh, tag] of [[360, 740, "04b-now-playing-360x740"], [412, 915, "04c-now-playing-412x915"]]) {
    await P.emulate({ width: w, height: hh, touch: true }); await sleep(700);
    await P.shot(tag); await npCheck(`${w}x${hh}`);
  }
  await P.emulate({ width: 393, height: 851, touch: true }); await sleep(700);
  // The Now Playing "more" menu carries Download to this device; the output control sits in the secondary row.
  check("no floating web-player overlay", await P.eval(`!document.querySelector('.web-player-extras')`));
  check("output control is in the Now Playing secondary row", await P.eval(`!!document.querySelector('footer.player .player-right .output-phone, footer.player .player-right .output-phone-unavailable')`));
  await P.tap('footer.player .player-overflow-trigger'); await sleep(400);
  check("Now Playing more menu offers Download to this device", await P.eval(`!![...document.querySelectorAll('.player-overflow-menu [role^="menuitem"]')].find(e=>e.textContent.includes('Download to this device'))`));
  await P.shot("04d-now-playing-more-menu");
  await P.key('Escape'); await P.tap('.phone-np-handle button'); await sleep(500);
  if (!(await P.eval(`!document.querySelector('.now-playing-view')`))) await P.back();
  await P.tap('footer.player .now-playing-open'); await sleep(600);
  // queue sheet over Now Playing
  await P.tap('footer.player .queue-toggle'); await sleep(600);
  check("queue opens as a sheet over Now Playing", await P.eval(`!!document.querySelector('.player-panel-host .playback-queue-panel')`));
  await P.shot("05-queue-sheet");
  // back closes queue first, then Now Playing
  await P.back();
  check("back closes the queue sheet only", await P.eval(`!document.querySelector('.player-panel-host') && !!document.querySelector('.now-playing-view')`));
  await P.back();
  check("back closes Now Playing", await P.eval(`!document.querySelector('.now-playing-view')`));
  // swipe down to close Now Playing
  await P.tap('footer.player .now-playing-open'); await sleep(600);
  await P.swipe(196, 20, 196, 300, 10, 16); await sleep(500);
  check("swipe down on the handle closes Now Playing", await P.eval(`!document.querySelector('.now-playing-view')`));
  await P.shot("06-after-swipe-close");
  // sort/filter sheet
  await P.tap('.phone-tools-open'); await sleep(500);
  check("sort/filter opens as a bottom sheet", await P.eval(`(()=>{const e=document.querySelector('.table-tools.phone-sheet-open');return !!e&&Math.abs(e.getBoundingClientRect().bottom-innerHeight)<2})()`));
  await P.shot("07-sort-filter-sheet");
  await P.back(); await sleep(300);
  check("back closes the sort/filter sheet", await P.eval(`!document.querySelector('.table-tools.phone-sheet-open')`));
  // swipe right = play next, swipe left = add to queue
  const q0 = (await P.snap()).queue;
  await P.swipeOn('li[data-track-index="4"]', 160); await sleep(600);
  const q1 = (await P.snap()).queue;
  await P.swipeOn('li[data-track-index="5"]', -160); await sleep(600);
  const q2 = (await P.snap()).queue;
  check("swipe right plays next", q1.length === q0.length + 1, JSON.stringify([q0.length, q1.length]));
  check("swipe left adds to the queue", q2.length === q1.length + 1, JSON.stringify([q1.length, q2.length]));
  // long press opens the row menu
  await P.longPress('li[data-track-index="3"]'); await sleep(500);
  check("long press opens the row context menu", await P.eval(`!!document.querySelector('dialog[open].playlist-menu, [role="menu"], dialog[open]')`));
  await P.shot("08-long-press-menu");
  check("row menu offers Download to this device", await P.eval(`!![...document.querySelectorAll('dialog[open] button, [role="menu"] button')].find(e=>e.textContent.includes('Download to this device'))`));
  await P.key('Escape');
  // tabs
  await P.tap(tab("Search")); await sleep(800); await P.shot("09-search");
  await P.tap(tab("Radio")); await sleep(800); await P.shot("10-radio");
  await P.tap(tab("Home")); await sleep(800); await P.shot("11-home-history");
  await P.tap(tab("More")); await sleep(500); await P.shot("12-more");
  check("More sheet shows no 'could not be loaded' text", await P.eval(`!document.body.innerText.includes('could not be loaded')`));
    check("More sheet lists Settings", await P.eval(`!!document.querySelector('.phone-more-settings')`));
  await P.tap('.phone-more-settings'); await sleep(800); await P.shot("13-settings");
  check("opening Settings from More closes the sheet", await P.eval(`!document.querySelector('.library-sidebar.drawer-open')`));
  // page back via the history stack
  await P.back(); await sleep(800);
  check("back gesture steps back a page", await P.eval(`document.querySelector('main')?.dataset.view!=='settings'`));

  // ---- queue sheet: touch drag reorder, swipe to remove, swipe the handle down
  await P.tap(tab("Library")); await sleep(1000);
  await P.waitFor(`document.querySelectorAll('li[data-track-index]').length>=6`, "library rows");
  await P.tap('li[data-track-index="0"]');
  await P.waitFor(`window.__burrataWebPlayer.diagnostics().currentTime>0.5`, "playback", 20000);
  await P.tap('footer.player .now-playing-open'); await sleep(600);
  await P.tap('footer.player .queue-toggle'); await sleep(700);
  const before = (await P.snap()).queue;
  // drag handle of row 1 down onto row 4
  const h = await P.rect('article[data-queue-index="1"] .queue-drag-select');
  const t = await P.rect('article[data-queue-index="2"]');
  await P.touch("touchStart", h.x + h.w/2, h.y + h.h/2);
  for (let i=1;i<=10;i++){ await sleep(20); await P.touch("touchMove", h.x + h.w/2, h.y + h.h/2 + ((t.y + t.h/2 - (h.y+h.h/2))*i)/10); }
  await P.shot("14-queue-dragging");
  await P.touch("touchEnd", h.x + h.w/2, t.y + t.h/2); await sleep(900);
  const after = (await P.snap()).queue;
  check("touch drag reorders the queue", JSON.stringify(after) !== JSON.stringify(before) && after[2] === before[1], after.join(","));
  check("queue reorder acknowledged (no move error)", await P.eval(`!document.querySelector('.playback-queue-panel').textContent.includes('Could not finish moving')`));
  // swipe left removes a row
  await P.swipeOn('article[data-queue-index="3"]', -170); await sleep(900);
  const removed = (await P.snap()).queue;
  check("swipe left removes a queued row", removed.length === after.length - 1, `${after.length}->${removed.length}`);
  await P.shot("15-queue-after-remove");
  // swipe down on the queue handle closes the queue sheet
  await P.swipe(196, (await P.rect('.playback-queue-panel .phone-sheet-handle')).y + 20, 196, 600, 10, 16); await sleep(500);
  check("swipe down on the queue handle closes the queue sheet", await P.eval(`!document.querySelector('.player-panel-host')`));
  if (process.env.PHONE_SERVER_DOWNLOAD !== "0") {
    await P.tap(tab("Library")); await sleep(800);
    await serverDownloadCase({ B: P, check, say, sleep, W, shot: (n) => P.shot("phone-" + n), daemon: DAEMON, base: BASE, phone: true });
  }
  const unsupported = await P.eval(`JSON.stringify([...new Set(window.__unsupported||[])])`);
  say(`desktop-only commands answered "unsupported" by the web client (callers swallow them; informational): ${unsupported}`);
  check("no 'desktop app' error text on screen", await P.eval(`!/only available in the Burrata desktop app|Unknown tool/.test(document.body.innerText)`), await P.eval(`(document.body.innerText.match(/.{0,120}(only available in the Burrata desktop app|Unknown tool).{0,60}/)||[''])[0]`));
}

try {
  const P = await browser("phone", 9470, { width: 393, height: 851 });
  const phone = { width: 393, height: 851, touch: true };
  await P.emulate(phone);
  await P.send("Page.addScriptToEvaluateOnNewDocument", { source: "window.__unsupported=[];window.__burrataCallLog=(c,ok)=>{if(!ok)window.__unsupported.push(c)}" });
  await P.goto(`${BASE}/#pair=${pairCode()}`);
  await P.waitFor("!!window.__burrataWebPlayer", "web player installed");
  await P.waitFor(`!!document.querySelector('.phone-library-home')`, "library home");
  await sleep(800);
  await P.shot("01-home");
  const scenario = process.env.PHONE_SCENARIO ? (await import(path.resolve(process.env.PHONE_SCENARIO))).default : HAVE_SEED ? phoneWalk : null;
  if (scenario) await scenario({ P, check, say, sleep, BASE, SHOTS });
  // Desktop layout stays as it was above the breakpoint: shots at a few widths for comparison against a base build.
  const sizes = (process.env.PHONE_DESKTOP_SIZES || "1440x900").split(",").map((v) => v.split("x").map(Number));
  const D = await browser("desktop", 9471, { width: 1440, height: 900 });
  for (const [width, height] of sizes) {
    await D.emulate({ width, height, touch: false });
    await D.goto(`${BASE}/#pair=${pairCode()}`);
    await D.waitFor("!!window.__burrataWebPlayer", "desktop player");
    await D.waitFor(`document.querySelectorAll('li[data-track-index]').length>=${HAVE_SEED ? 6 : 0}`, "desktop rows").catch(() => {});
    await sleep(1000);
    await D.shot(`desktop-${width}x${height}`);
  }
  // The sharing indicator never changes the playback bar's height: with it, in its widest (party) form, and without it.
  for (const width of [412, 570, 1280]) {
    await D.emulate({ width, height: 900, touch: false });
    await D.goto(`${BASE}/#pair=${pairCode()}`);
    await D.waitFor("!!window.__burrataWebPlayer", "player for the playbar height check");
    await D.waitFor(`!!document.querySelector('footer.player .share-indicator-button')`, "share indicator", 15000).catch(() => {});
    await sleep(800);
    const measure = () => D.eval(`Math.round(document.querySelector('footer.player').getBoundingClientRect().height*10)/10`);
    const withIcon = await measure();
    const present = await D.eval(`!!document.querySelector('footer.player .share-indicator-button')`);
    await D.eval(`(()=>{const b=document.querySelector('footer.player .share-indicator-button');if(b){b.dataset.state='party';b.insertAdjacentHTML('beforeend','<span>Party</span><span>12</span>')}})()`);
    await sleep(200);
    const party = await measure();
    await D.eval(`document.querySelector('footer.player .share-indicator-button')?.remove()`);
    await sleep(200);
    const without = await measure();
    check(`playback bar height is the same with sharing on and off at ${width}px`, present && withIcon === without && party === without, `with ${withIcon}, party ${party}, without ${without}, indicator ${present}`);
    await D.shot(`playbar-share-${width}`);
  }
} catch (e) {
  console.error(e.stack || e);
  console.error("--- daemon log ---\n" + fs.readFileSync(path.join(W, "daemon.log"), "utf8").slice(-1500));
  process.exitCode = 1;
}
const failed = results.filter((r) => !r.ok);
say(`${results.length - failed.length}/${results.length} checks passed; shots in ${SHOTS}`);
if (failed.length) process.exitCode = 1;
process.exit(process.exitCode || 0);
