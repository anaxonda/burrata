#!/usr/bin/env node
// Phone layout check (needs a real WebView; jsdom has no layout): in landscape Now Playing the seek row must not intersect
// any header/transport/tab control, for Compact, Full width at the bottom and Full width at the top.
//   adb -s SERIAL forward tcp:9222 localabstract:webview_devtools_remote_<pid>
//   node scripts/dev/check-landscape-seek-layout.mjs        (the phone must be in landscape, Now Playing open)
import { execSync } from "node:child_process";
const targets = await (await fetch("http://127.0.0.1:9222/json")).json();
const ws = new WebSocket(targets.find((t) => t.type === "page").webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0; const pending = new Map();
ws.onmessage = (m) => { const d = JSON.parse(m.data); pending.get(d.id)?.(d); };
const ev = (expression) => new Promise((res) => { const i = ++id; pending.set(i, res); ws.send(JSON.stringify({ id: i, method: "Runtime.evaluate", params: { expression, returnByValue: true } })); }).then((d) => d.result?.result?.value);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const MEASURE = `(() => {
  const r = (el) => { const b = el.getBoundingClientRect(); return { x: b.x, y: b.y, w: b.width, h: b.height, label: el.getAttribute("aria-label") || el.textContent.trim().slice(0, 20) }; };
  const bar = document.querySelector(".player-scrubber"); if (!bar) return { error: "no seek row" };
  const controls = [...document.querySelectorAll(".phone-np-handle button, .phone-player-tabs button, .player-transport button, .player-overflow button, .device-chip, .player-title a, .player-title button")]
    .filter((el) => el.offsetWidth && el.offsetHeight).map(r);
  return { bar: r(bar), controls };
})()`;
const hit = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
let failed = false;
for (const mode of ["compact", "bottom", "top"]) {
  await ev(`localStorage.setItem("burrata.landscape-seek.v1", ${JSON.stringify(mode)}); location.reload(); 1`);
  await sleep(6000);
  execSync(`adb -s ${process.env.ANDROID_SERIAL || "RF8M218MMHP"} shell input tap 1100 1010`); // opens Now Playing from the mini bar
  await sleep(2500);
  const m = await ev(MEASURE);
  if (m.error) { console.log(`FAIL ${mode}: ${m.error}`); failed = true; continue; }
  if (!m.bar.h) { console.log(`FAIL ${mode}: seek row has no size (Now Playing not open)`); failed = true; continue; }
  const bad = m.controls.filter((c) => hit(m.bar, c));
  const onScreen = m.bar.y >= 0 && m.bar.y + m.bar.h <= (await ev("innerHeight"));
  console.log(`${bad.length || !onScreen ? "FAIL" : "PASS"} ${mode}: bar y=${Math.round(m.bar.y)} h=${Math.round(m.bar.h)} ${bad.map((c) => "overlaps " + c.label).join(", ")}`);
  if (bad.length || !onScreen) failed = true;
}
ws.close(); process.exit(failed ? 1 : 0);
