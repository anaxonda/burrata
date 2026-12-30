#!/usr/bin/env node
// End-to-end check of the plain-HTTP party guest listener with a real browser (headless Chromium):
// a guest opens the party link over http://, joins, searches, adds a track, and the owner/paired-device
// endpoints are refused over that listener. Start the test daemon first:
//
//   npm run build
//   BURRATA_E2E_UI_DIR=$PWD/dist BURRATA_E2E_OUT=/tmp/e2e.json scripts/dev/heavy cargo test -p burrata-daemon \
//     --test plain_http -- --ignored e2e_serve
//   node scripts/dev/party-plain-http-check.mjs /tmp/e2e.json     # then writes /tmp/e2e.json.stop when done
import { spawn } from "node:child_process";
import { browserProfile } from "./browser-profile.mjs";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const info = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const shots = process.env.E2E_SHOTS || fs.mkdtempSync(path.join(os.tmpdir(), "party-shots-"));
fs.mkdirSync(shots, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const results = [];
const check = (name, ok, detail = "") => { results.push(ok); console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  (" + detail + ")" : ""}`); };
const port = 9777;
const { directory: profile, children } = browserProfile("party-chrome-");
const chrome = spawn(process.env.CHROME || "/usr/bin/chromium", ["--headless=new", `--user-data-dir=${profile}`, `--remote-debugging-port=${port}`, "--no-first-run", "--disable-gpu", "--mute-audio", "--no-sandbox", "--window-size=420,860", "about:blank"], { stdio: "ignore" });
children.push(chrome);
let page;
for (let i = 0; i < 150 && !page; i++) { try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === "page"); } catch {} if (!page) await sleep(200); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r, j) => { ws.onopen = r; ws.onerror = j; });
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); } };
const send = (method, params = {}) => new Promise((res, rej) => { const i = ++id; pending.set(i, (d) => (d.error ? rej(new Error(method + ": " + JSON.stringify(d.error))) : res(d.result))); ws.send(JSON.stringify({ id: i, method, params })); });
await send("Page.enable"); await send("Runtime.enable");
const ev = async (expr) => { const r = await send("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 300)); return r.result.value; };
const waitFor = async (expr, what, ms = 30000) => { const end = Date.now() + ms; while (Date.now() < end) { try { const v = await ev(expr); if (v) return v; } catch {} await sleep(300); } throw new Error("timeout waiting for " + what); };
const shot = async (n) => { const r = await send("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(path.join(shots, n + ".png"), Buffer.from(r.data, "base64")); };
const fetchIn = (url, init = {}) => ev(`fetch(${JSON.stringify(url)}, ${JSON.stringify({ credentials: "include", ...init })}).then(async r => ({status: r.status, body: await r.text()})).catch(e => ({status: 0, body: String(e)}))`);

try {
  check("the party link is plain http on the LAN listener", info.partyLink.startsWith("http://") && info.partyLink.startsWith(info.plain), info.partyLink.replace(/#.*/, "#..."));
  await send("Page.navigate", { url: info.partyLink });
  await waitFor("!!document.querySelector('[data-testid=party-name]')", "the join page");
  await ev(`(()=>{const i=document.querySelector('[data-testid=party-name]');i.value='Ann';i.dispatchEvent(new Event('input',{bubbles:true}));return true})()`);
  await sleep(300);
  await ev(`document.querySelector('[data-testid=party-join] form button[type=submit]').click()`);
  await waitFor("!!document.querySelector('[data-testid=party-guest]')", "the guest view");
  check("the guest joins the party over plain http", true);
  await shot("guest-joined");
  await ev(`(()=>{const i=document.querySelector('[data-testid=party-search]');i.value='guestsong';i.dispatchEvent(new Event('input',{bubbles:true}));return true})()`);
  await sleep(300);
  await ev(`document.querySelector('.pane form button').click()`);
  await waitFor("document.querySelectorAll('[data-testid=party-results] li').length > 0", "search results");
  await ev(`[...document.querySelectorAll('[data-testid=party-results] button')].find(b=>/^Add$/.test(b.textContent)).click()`);
  await waitFor("/Added/.test(document.querySelector('[data-testid=party-notice]')?.textContent || '')", "the Added confirmation");
  check("the guest searched and added a track", true);
  await shot("guest-added");
  await waitFor("!document.querySelector('[data-testid=party-notice]')", "the Added confirmation to disappear", 15000);
  check("the Added confirmation disappears by itself", true);
  const queue = await ev(`document.querySelector('[data-testid=party-up-next-count]')?.textContent || ''`);
  await ev(`[...document.querySelectorAll('.tabs button')].find(b=>/Queue/.test(b.textContent)).click()`);
  await waitFor("document.querySelectorAll('[data-testid=party-queue] li:not(.muted)').length === 1", "the queued track");
  check("Up next counts the one upcoming track", /\(1\)/.test(await ev(`document.querySelector('[data-testid=party-up-next-count]')?.textContent || ''`)), queue);
  await shot("guest-queue");

  // Everything else is refused over plain http, from the guest's own session.
  const refused = [];
  for (const [method, url] of [["POST", "/v1/pair/device"], ["POST", "/v1/web/invitations"], ["GET", "/v1/web/setup"], ["GET", "/v1/web/ca.crt"], ["GET", "/automation/tools"], ["GET", "/v1/commands"]]) {
    const r = await fetchIn(url, { method, headers: { "x-burrata-request": "1", "content-type": "application/json" }, ...(method === "POST" ? { body: "{}" } : {}) });
    refused.push(`${method} ${url} -> ${r.status}`);
    if (r.status !== 403) check(`${method} ${url} is refused`, false, String(r.status));
  }
  check("owner, device, certificate and management endpoints answer 403 over plain http", !results.includes(false), refused.join("; "));
  const owner = await fetchIn("/v1/call", { method: "POST", headers: { authorization: `Bearer ${info.ownerToken}`, "content-type": "application/json" }, body: JSON.stringify({ name: "get_party", arguments: {} }) });
  check("an owner bearer token is refused over plain http", owner.status === 403 && /PLAIN_HTTP_SCOPE/.test(owner.body), String(owner.status));
  const pair = await fetchIn("/v1/web/pair", { method: "POST", headers: { "x-burrata-request": "1", "content-type": "application/json" }, body: JSON.stringify({ code: info.ownerCode }) });
  check("an owner pairing code does not pair over plain http", pair.status === 401, String(pair.status));
  const own = await fetchIn("/v1/call", { method: "POST", headers: { "x-burrata-request": "1", "content-type": "application/json" }, body: JSON.stringify({ name: "get_network_share", arguments: {} }) });
  check("the guest session cannot call owner tools", /TOKEN_SCOPE_DENIED|REMOTE_FORBIDDEN/.test(own.body), own.body.slice(0, 120));
} catch (error) {
  check("script ran to the end", false, String(error.message || error));
  await shot("failure").catch(() => {});
  console.log("page text:", String(await ev("document.body.innerText").catch(() => "")).slice(0, 300).replace(/\n/g, " | "));
} finally {
  fs.writeFileSync(process.argv[2] + ".stop", "");
  console.log(`screenshots: ${shots}`);
  process.exit(results.every(Boolean) ? 0 : 1);
}
