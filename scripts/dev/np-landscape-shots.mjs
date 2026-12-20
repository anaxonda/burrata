#!/usr/bin/env node
// Now Playing in short landscape viewports: screenshots + geometry assertions (nothing overlaps, nothing is clipped).
//   node scripts/dev/np-landscape-shots.mjs --url http://127.0.0.1:14203 --out DIR [--sizes 1140x400,900x360]
// Uses the ui-shots stub bridge plus a playing track with a long title. Exits 1 when a check fails.
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out", "np-shots"));
const URL_BASE = arg("url", "http://127.0.0.1:14203");
const sizes = arg("sizes", "1140x400,900x360,800x400,1140x500,390x844").split(",").map(s => s.split("x").map(Number));
const STYLE = arg("style", "square"), BG = arg("bg", "ambient"), COVER = arg("cover", "");
const MOVE = arg("move", "drift");
const SIDE = arg("side", "0");
const themes = arg("themes", "dark,light").split(",");
fs.mkdirSync(OUT, { recursive: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const playing = `(() => {
  window.__errs = []; const ce = console.error; console.error = (...x) => { window.__errs.push(x.map(String).join(" ").slice(0, 300)); ce(...x); }; addEventListener("unhandledrejection", e => window.__errs.push("rej " + String(e.reason).slice(0, 300)));
  const inv = window.__TAURI__.core.invoke;
  const track = { id: "np1", provider: "local", providerId: "np1", sourceUrl: "", artist: "Daft Punk", title: "Instant Crush (feat. Julian Casablancas) - Extended Anniversary Mix", album: "Random Access Memories (Deluxe Edition)", trackNumber: 5, durationSeconds: 337, favorite: true, provenance: {}, localAvailability: "available", localPath: "/music/np1.flac", artworkUrl: null };
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: "np1", entryId: "e1", track, candidate: null, queue: [track], queueRevision: 1, queueOffset: 0, queueTotal: 1, queueEntryIds: ["e1"], currentIndex: 0, paused: false, position: 85, duration: 337, volume: 0.8, canSeek: true, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  window.__TAURI__.core.invoke = async (cmd, a) => (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(cmd)) ? null : (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(cmd) || ["get_playback_snapshot", "migrate_native_playback"].includes(a?.name)) ? snap : inv(cmd, a);
})();`;
const MEASURE = `(() => {
  const vis = el => el && el.offsetWidth > 0 && el.offsetHeight > 0 && getComputedStyle(el).visibility !== "hidden";
  const box = (el, name) => { const b = el.getBoundingClientRect(); return { name, x: b.x, y: b.y, w: b.width, h: b.height, r: b.right, b: b.bottom }; };
  const footer = document.querySelector("footer.player");
  const pick = (sel, name) => [...document.querySelectorAll(sel)].filter(vis).map((e, i) => box(e, name + (i ? i : "")));
  const items = [
    ...pick(".phone-np-handle button", "collapse"), ...pick("footer.player .player-track-title:not(.np-return *)", "title"),
    ...pick("footer.player .player-track-artist", "artist"), ...pick("footer.player .phone-recording-links button", "link"),
    ...pick("footer.player .player-scrubber", "seek"), ...pick("footer.player .player-transport button", "transport"),
    ...pick(".phone-player-tabs [role=tab]", "tab"), ...pick("footer.player .player-overflow button", "more"),
    ...pick("footer.player .device-chip", "device"), ...pick("footer.player .share-indicator-button", "share"),
  ];
  const art = document.querySelector(".now-playing-view .hero-art"); if (vis(art)) items.push(box(art, "cover"));
  return { w: innerWidth, h: innerHeight, items, scrollW: document.documentElement.scrollWidth, scrollH: document.documentElement.scrollHeight, title: document.querySelector("footer.player .player-track-title:not(.np-return *)")?.textContent };
})()`;
// Pairs that may legitimately touch/contain each other.
const hit = (a, b) => a.x < b.r - 0.5 && b.x < a.r - 0.5 && a.y < b.b - 0.5 && b.y < a.b - 0.5;
let failed = false;
for (const theme of themes) for (const [w, h] of sizes) {
  const landscape = w > h;
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: true }, theme);
  await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `localStorage.setItem("burrata.np-artwork-style.v1", ${JSON.stringify(STYLE)}); localStorage.setItem("burrata.np-background.v1", ${JSON.stringify(BG)}); localStorage.setItem("burrata.np-bg-movement.v1", ${JSON.stringify(MOVE)}); localStorage.setItem("burrata.np-side-lyrics.v1", ${JSON.stringify(SIDE)});` + playing.replace('artworkUrl: null', `artworkUrl: ${JSON.stringify(COVER || null)}`) });
  await p.goto(URL_BASE + "/");
  const desktop = w > 700;
  for (let i = 0; i < 12; i++) {
    const open = await p.eval(desktop ? `document.querySelector('footer.player button[aria-label="Full-screen Now Playing"]:not(:disabled)')?.click() ?? false` : `(() => { const b = document.querySelector("footer.player .now-playing-open:not(:disabled)"); b?.click(); return Boolean(document.querySelector(".now-playing-view")); })()`);
    await sleep(600);
    if (await p.eval(`Boolean(document.querySelector(".now-playing-view"))`)) break;
  }
  await sleep(2500);
  if (process.env.DEBUG_NP) console.log(p.errors(), await p.eval("JSON.stringify([typeof window.__TAURI__.core.invoke, document.querySelector(\".app-shell\")?.className, JSON.stringify(window.__unknown), document.body.innerText.match(/[^\\n]*(layback|nable)[^\\n]*/g)])"));
  if (process.env.DEBUG_NP) console.log(await p.eval("(async()=>JSON.stringify([(await window.__TAURI__.core.invoke(\"migrate_native_playback\",{legacy:null})).status, JSON.stringify(window.__errs)]))()"));
  if (arg("measure", "") ) {
    await p.s("Performance.enable");
    const task = async () => (await p.s("Performance.getMetrics")).metrics.find(x => x.name === "TaskDuration")?.value ?? 0;
    const secs = Number(arg("measure", "15")), t0 = await task(); await sleep(secs * 1000);
    console.log(`main-thread busy ${(((await task()) - t0) / secs * 100).toFixed(1)}% over ${secs}s (${w}x${h}, style=${STYLE}, bg=${BG}, movement=${MOVE})`);
  }
  const m = await p.eval(MEASURE);
  if (p.errors().length) console.log("page errors", p.errors().slice(0, 3));
  const file = path.join(OUT, `np-${w}x${h}-${theme}${STYLE === "record" ? "-record" : ""}${BG === "black" ? "-black" : ""}${SIDE === "1" ? "-side" : ""}.png`);
  await p.shot(file);
  const bad = [];
  if (!m?.items?.length && !desktop) bad.push("Now Playing did not open");
  else {
    const get = n => m.items.filter(i => i.name.startsWith(n));
    const solid = desktop ? [] : m.items.filter(i => i.name !== "cover");
    for (let i = 0; i < solid.length; i++) for (let j = i + 1; j < solid.length; j++) if (hit(solid[i], solid[j])) bad.push(`${solid[i].name} overlaps ${solid[j].name}`);
    for (const it of m.items) if (it.name !== "cover" && it.x < -0.5 || it.y < -0.5 || it.r > m.w + 0.5 || it.b > m.h + 0.5) bad.push(`${it.name} outside viewport (${Math.round(it.x)},${Math.round(it.y)} ${Math.round(it.r)}x${Math.round(it.b)})`);
    if (m.scrollH > m.h + 1 || m.scrollW > m.w + 1) bad.push(`document scrolls ${m.scrollW}x${m.scrollH}`);
    if (landscape && !desktop) { for (const n of ["title", "seek", "tab", "more"]) if (!get(n).length) bad.push(`no ${n}`); }
  }
  console.log(bad.length ? "FAIL" : "PASS", theme, `${w}x${h}`, bad.join("; "), file);
  if (bad.length) failed = true;
  await p.close();
}
process.exit(failed ? 1 : 0);
