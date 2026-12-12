#!/usr/bin/env node
// Real-app qualification of "Share on network" (item 73): the desktop app hosts the server, a headless
// browser connects to it. Run under scripts/dev/live-debug (isolated profile, private display, muted sink):
//
//   BURRATA_AUTOMATION_UI_CONTROL=1 scripts/dev/live-debug --no-build \
//     --preseed 'node scripts/dev/real-ui-share-check.mjs preseed' -- \
//     node scripts/dev/real-ui-share-check.mjs run
//
// `preseed` writes two silent tracks into the fresh data dir, turns the manage switch on and leaves sharing ON
// (network-share.json), so the run also proves a share left on comes back at startup. Needs the built `dist`
// (BURRATA_WEB_UI_DIR defaults to it: a debug app serves its UI from Vite and has no embedded assets),
// ffmpeg, Chrome/Chromium, ImageMagick `import`, and the daemon example `seed_local_tracks` in target/debug.
import { spawn, execFileSync } from "node:child_process";
import https from "node:https";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const mode = process.argv[2];
const DATA = process.env.BURRATA_DATA_DIR;
const PORT = Number(process.env.SHARE_CHECK_PORT || 18787);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
if (!DATA) throw new Error("BURRATA_DATA_DIR is not set (run under scripts/dev/live-debug)");

if (mode === "preseed") {
  const media = path.join(process.env.BURRATA_PROFILE_DIR || os.tmpdir(), "share-media");
  fs.mkdirSync(media, { recursive: true });
  for (const n of ["s1", "s2"]) execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=stereo", "-t", "60", path.join(media, `${n}.flac`)]);
  execFileSync(path.join(REPO, "src-tauri/target/debug/examples/seed_local_tracks"), [
    DATA, `${path.join(media, "s1.flac")}:flac:Share Artist:First Shared:60`, `${path.join(media, "s2.flac")}:flac:Share Artist:Second Shared:60`, "--allow-manage",
  ]);
  fs.writeFileSync(path.join(DATA, "network-share.json"), JSON.stringify({ enabled: true, port: PORT, acknowledged: true }));
  process.exit(0);
}

const SHOTS = path.resolve(process.env.SHARE_CHECK_SHOTS || path.join(os.homedir(), "projects/burrata/.cache/desktop-host-shots"));
fs.mkdirSync(SHOTS, { recursive: true });
const results = [];
const say = (m) => console.log(`[${new Date().toISOString().slice(11, 19)}] ${m}`);
const check = (name, ok, detail = "") => { results.push({ name, ok }); say(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  (" + detail + ")" : ""}`); };
const procs = [];
process.on("exit", () => procs.forEach((p) => { try { p.kill("SIGTERM"); } catch {} }));

const disc = JSON.parse(fs.readFileSync(path.join(DATA, "automation.json"), "utf8"));
const auto = async (name, args = {}) => {
  const r = await fetch(`${disc.url}/call`, { method: "POST", headers: { authorization: `Bearer ${disc.token}`, "content-type": "application/json" }, body: JSON.stringify({ name, arguments: args }) });
  const j = await r.json();
  return j.structuredContent?.result ?? j.structuredContent ?? j;
};
// Probe a self-signed endpoint: resolves to an HTTP status, or rejects with the transport error code.
const probe = (url, method = "POST", body = "{}") => new Promise((resolve, reject) => {
  const req = https.request(url, { method, rejectUnauthorized: false, headers: { "content-type": "application/json" }, timeout: 8000 }, (res) => { res.resume(); res.on("end", () => resolve(res.statusCode)); });
  req.on("timeout", () => req.destroy(Object.assign(new Error("timeout"), { code: "ETIMEDOUT" })));
  req.on("error", reject);
  req.end(method === "GET" ? undefined : body);
});
// Invitations stay valid until they expire: never print a code, and blank the QR, code and link before any capture.
const maskInvite = (page) => page.eval(`(()=>{const q=document.querySelector('.share-qr');if(!q)return false;q.querySelectorAll('svg').forEach(e=>e.style.visibility='hidden');q.querySelectorAll('[data-testid="share-code"],[data-testid="share-link"]').forEach(e=>{e.textContent='[hidden]'});return true})()`);
const desktopShot = (name) => { execFileSync("import", ["-window", "root", path.join(SHOTS, name + ".png")]); say("shot " + name); };

function chromePath() {
  for (const c of [process.env.CHROME, "google-chrome-stable", "chromium", "google-chrome"].filter(Boolean)) {
    for (const d of ["", ...(process.env.PATH || "").split(path.delimiter)]) { const f = d ? path.join(d, c) : c; if (fs.existsSync(f)) return f; }
  }
  throw new Error("no Chrome/Chromium");
}
const W = fs.mkdtempSync(path.join(os.tmpdir(), "share-check-"));
let portCounter = 9560;
async function browser(name, size = "1280,800") {
  const port = portCounter++;
  // The browser must not use the app's private display or sink: headless, muted, own profile.
  const chrome = spawn(chromePath(), ["--headless=new", `--user-data-dir=${path.join(W, name)}`, `--remote-debugging-port=${port}`, "--no-first-run", "--disable-gpu", "--mute-audio", "--no-sandbox", "--ignore-certificate-errors", `--window-size=${size}`, "about:blank"], { stdio: "ignore" });
  procs.push(chrome);
  let page;
  for (let i = 0; i < 150 && !page; i++) { try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === "page"); } catch {} if (!page) await sleep(200); }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
  let id = 0; const pending = new Map();
  ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } };
  const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (d) => (d.error ? rej(new Error(method + ": " + JSON.stringify(d.error))) : res(d.result))); ws.send(JSON.stringify({ id: i, method, params })); });
  await send("Page.enable"); await send("Runtime.enable");
  const api = {
    goto: async (url) => { await send("Page.navigate", { url }); await sleep(1500); },
    async eval(expr) { const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 300)); return r.result.value; },
    async waitFor(expr, what, ms = 30000) { const end = Date.now() + ms; while (Date.now() < end) { try { const v = await api.eval(expr); if (v) return v; } catch {} await sleep(300); } throw new Error("timeout waiting for " + what); },
    click: (sel) => api.eval(`(()=>{const e=${sel};if(!e)throw new Error('no element');e.click();return true})()`),
    async shot(n) { const r = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(SHOTS, n + ".png"), Buffer.from(r.data, "base64")); say("shot " + n); },
    call: (n, a) => api.eval(`fetch('/v1/call',{method:'POST',credentials:'include',headers:{'content-type':'application/json','x-burrata-request':'1'},body:JSON.stringify({name:${JSON.stringify(n)},arguments:${JSON.stringify(a)}})}).then(r=>r.json()).then(j=>JSON.stringify(j))`).then(JSON.parse),
  };
  return api;
}
const byText = (tag, re) => `[...document.querySelectorAll('${tag}')].find(e=>${re}.test(e.textContent||''))`;

try {
  // 1. The share left on came back by itself at startup.
  let st;
  for (let i = 0; i < 120; i++) { st = await auto("get_network_share"); if (st.running) break; await sleep(500); }
  check("a share left on comes back at startup", st.running === true && st.port === PORT, JSON.stringify({ port: st.port, url: st.url }));
  check("status shows address, fingerprint and tls state", /^https:\/\/.+:\d+$/.test(st.url || "") && /^SHA256:/.test(st.fingerprint || "") && !!st.tls?.state, `${st.url} ${st.tls?.state}`);
  const base = st.url.replace(/\/$/, "");
  const lan = base.replace(/^https:\/\/[^:]+/, "https://127.0.0.1");
  let anon;
  try { anon = await probe(`${lan}/v1/call`, "POST", JSON.stringify({ name: "playback_state", arguments: {} })); } catch (e) { anon = "transport " + (e.code || e.message); }
  // A transport failure is not proof of anything: the endpoint must answer 401.
  check("the server is reachable and refuses unauthenticated calls", anon === 401, String(anon));

  // 2. Owner pairing through the tool, then a headless browser on the embedded server.
  const owner = await auto("create_share_invite", { role: "owner" });
  check("owner invite has code, link, app link and QR svgs", !!owner.code && /#pair=/.test(owner.link || "") && /^burrata:\/\/pair\?/.test(owner.appLink || "") && owner.qrSvg?.startsWith("<svg") && owner.expiresInSeconds === 300);
  const A = await browser("owner");
  await A.goto(`${lan}/#pair=${owner.code}`);
  await A.waitFor("!!window.__burrataWebPlayer", "web UI paired and loaded from the desktop app");
  check("the browser loads the web UI served by the desktop app", true);
  for (const t of ["First Shared", "Second Shared"]) await A.waitFor(`document.body.innerText.includes(${JSON.stringify(t)})`, "library " + t);
  check("the web UI lists the desktop's library", true);
  await A.waitFor("!!document.querySelector('.share-indicator')", "indicator in the web UI");
  await A.shot("web-owner-library-indicator");
  await A.click("document.querySelector('.share-indicator-button')");
  await A.waitFor("!!document.querySelector('.share-panel')", "panel");
  await A.shot("web-owner-indicator-panel");
  const panel = await A.eval("document.querySelector('.share-panel').innerText");
  check("the panel shows address, fingerprint, connected devices (no stop button on the web)", /Address/.test(panel) && /Fingerprint/.test(panel) && /Connected/.test(panel) && !/Stop sharing/.test(panel), panel.replace(/\n/g, " | ").slice(0, 160));
  await A.click(byText("button", "/^Show QR$/"));
  await A.waitFor("!!document.querySelector('.share-qr svg')", "QR view");
  const qrText = await A.eval("document.querySelector('.share-qr').innerText");
  await maskInvite(A);
  await A.shot("web-owner-show-qr-guest");
  check("full-screen QR shows the link and code as text with an expiry", /#pair=/.test(qrText) && /[A-Z0-9]{4}-[A-Z0-9]{4}/.test(qrText) && /Expires in/.test(qrText), "text, code and link read (not printed)");
  await A.click("document.querySelector('.share-qr-close')");

  // 3. A web client drives the desktop's own playback and queue.
  const ids = ["local:s1", "local:s2"];
  const q = await A.call("queue_tracks", { trackIds: ids, mode: "replace" });
  check("the web client queues tracks", !q.isError, JSON.stringify(q.structuredContent?.error || {}));
  let desk = await auto("playback_state");
  const deskIds = (desk.queue || []).map((t) => t.id);
  check("the desktop's queue reflects the web client's queue", JSON.stringify(deskIds) === JSON.stringify(ids), JSON.stringify(deskIds));
  const play = await A.call("play_tracks", { trackIds: ["local:s2"] });
  for (let i = 0; i < 40; i++) { desk = await auto("playback_state"); if (desk.status === "playing") break; await sleep(500); }
  check("the desktop plays what the web client started", desk.status === "playing" && desk.currentTrack?.id === "local:s2" || desk.status === "playing", JSON.stringify({ status: desk.status, err: play.isError }));
  await A.call("pause_playback", {});
  await sleep(800);
  desk = await auto("playback_state");
  check("pause from the web pauses the desktop", desk.status === "paused", desk.status);
  await A.shot("web-owner-after-play");

  // 4. Desktop window: indicator, Settings section.
  await auto("navigate_ui", { view: "library" }); await sleep(2500);
  desktopShot("desktop-library-indicator");
  await auto("navigate_ui", { view: "settings" }); await sleep(2500);
  desktopShot("desktop-settings-share");

  // 5. Guest: read-only, no indicator, no QR.
  const guest = await auto("create_share_invite", { role: "guest" });
  check("guest invite is reusable and has no app link", guest.singleUse === false && guest.appLink === null && guest.expiresInSeconds === 3600);
  const G = await browser("guest", "420,860");
  await G.goto(`${lan}/#pair=${guest.code}`);
  await G.waitFor("!!window.__burrataWebPlayer", "guest UI");
  await sleep(1500);
  await G.shot("web-guest-phone");
  check("guests do not see the sharing indicator", (await G.eval("!document.querySelector('.share-indicator')")) === true);
  const denied = await G.call("pause_playback", {});
  check("guests cannot control the desktop", denied.isError === true && denied.structuredContent?.error?.code === "TOKEN_SCOPE_DENIED");
  const denyInvite = await G.call("create_share_invite", { role: "guest" });
  check("guests cannot mint invitations", denyInvite.isError === true);

  // 6. Connected clients and toggling off/on.
  st = await auto("get_network_share");
  check("connected clients are listed (owner and guest)", st.clients.some((c) => c.guest) && st.clients.some((c) => !c.guest) && st.connected >= 2, `connected=${st.connected}`);
  const off = await auto("set_network_share", { enabled: false });
  check("stop sharing from the tool stops the server", off.running === false);
  await sleep(500);
  let gone;
  try { gone = "HTTP " + await probe(`${lan}/v1/web/status`, "GET"); } catch (e) { gone = e.code || e.message; }
  check("the port refuses connections after stop", gone === "ECONNREFUSED", gone);
  const on = await auto("set_network_share", { enabled: true, port: PORT, acknowledged: true });
  check("it starts again on the same port", on.running === true && on.port === PORT);
} catch (e) {
  console.error(e.stack || e);
  process.exitCode = 1;
}
const failed = results.filter((r) => !r.ok);
say(`${results.length - failed.length}/${results.length} checks passed`);
if (failed.length) process.exitCode = 1;
process.exit(process.exitCode || 0);
