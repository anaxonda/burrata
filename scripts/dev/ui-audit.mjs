#!/usr/bin/env node
// Cross-layout UI audit: renders scenes at phone/tablet/desktop viewports in dark+light using the ui-shots stub bridge.
//   node scripts/dev/ui-audit.mjs --url http://127.0.0.1:14203 --out DIR [--only a,b] [--vp 390x844,...] [--theme dark]
// Scenes are JSON-ish steps (click/clickText/eval/wait) in ui-audit.scenes.json; `playing:true` injects a playing snapshot + queue.
import fs from "node:fs";
import path from "node:path";
import { session, click, clickText } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out", "audit-shots")), URL_BASE = arg("url", "http://127.0.0.1:14203");
const ONLY = arg("only", "").split(",").filter(Boolean);
const VPS = arg("vp", "390x844,844x390,820x1180,1440x900").split(",").map(s => s.split("x").map(Number));
const THEMES = arg("theme", "dark,light").split(",");
const sleep = ms => new Promise(r => setTimeout(r, ms));
fs.mkdirSync(OUT, { recursive: true });
const playing = (art) => `(() => {
  const ART = ${art ? JSON.stringify("data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#c0472f"/><stop offset="1" stop-color="#1d2f5c"/></linearGradient></defs><rect width="400" height="400" fill="url(#g)"/><circle cx="200" cy="200" r="120" fill="none" stroke="#fff" stroke-width="12"/><text x="200" y="215" font-size="44" text-anchor="middle" fill="#fff" font-family="sans-serif">ART</text></svg>')) : "null"};
  const inv = window.__TAURI__.core.invoke;
  const mk = (i, t, a, al) => ({ id: "q" + i, provider: "local", providerId: "q" + i, sourceUrl: "", artist: a, title: t, album: al, trackNumber: i + 1, durationSeconds: 200 + i * 11, favorite: i === 0, provenance: {}, localAvailability: "available", localPath: "/music/q" + i + ".flac", artworkUrl: ART });
  const queue = [mk(0, "Instant Crush (feat. Julian Casablancas) - Extended Anniversary Mix", "Daft Punk", "Random Access Memories (Deluxe Edition)"), mk(1, "Night Drive", "Aurora Vale", "Glass Harbour"), mk(2, "Glass Harbour", "Aurora Vale", "Glass Harbour"), mk(3, "Paper Moons", "Hollow Pines", "Static Garden"), mk(4, "Slow Bloom", "Copper Lane", "Low Tide")];
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: "q0", entryId: "e0", track: queue[0], candidate: null, queue, queueRevision: 1, queueOffset: 0, queueTotal: 5, queueEntryIds: queue.map((_, i) => "e" + i), currentIndex: 0, paused: false, position: 85, duration: 337, volume: 0.8, canSeek: true, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  const hist = queue.map((t, i) => ({ sessionId: "s" + i, id: "h" + i, track: t, playedAt: "2026-12-1" + i + "T10:00:00Z", position: 100, durationSeconds: t.durationSeconds, source: "local" }));
  window.__TAURI__.core.invoke = async (cmd, a) => { const n = cmd === "call_shared_tool" ? a.name : cmd;
    if (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(n)) return null;
    if (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(n)) return snap;
    if (["list_playback_history", "search_playback_history"].includes(n)) return { items: hist, entries: hist, total: hist.length };
    return inv(cmd, a); };
})();`;
const scenes = JSON.parse(fs.readFileSync(new URL("./ui-audit.scenes.json", import.meta.url), "utf8"));
for (const theme of THEMES) for (const [w, h] of VPS) for (const sc of scenes) {
  if (ONLY.length && !ONLY.includes(sc.name)) continue;
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 || h < 500 }, theme);
  try {
    await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(() => { const inv = window.__TAURI__.core.invoke; window.__TAURI__.core.invoke = async (c, a) => ["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(c === "call_shared_tool" ? a.name : c) ? null : inv(c, a); })()` });
    if (sc.playing) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: playing(sc.art) });
    if (sc.init) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: sc.init });
    await p.goto(URL_BASE + (sc.url ?? "/") + (sc.url && theme === "light" ? "?light=1" : ""));
    for (const st of sc.steps) {
      if (st.eval) { const v = await p.eval(st.eval); if (st.print) console.log("EVAL", JSON.stringify(v)); }
      if (st.click) await p.eval(click(st.click));
      if (st.clickText) await p.eval(`(() => { const t = ${JSON.stringify(st.clickText[1])}; const el = [...document.querySelectorAll(${JSON.stringify(st.clickText[0])})].filter(e => { const b = e.getBoundingClientRect(); return b.width > 0 && b.height > 0 && getComputedStyle(e).visibility !== "hidden"; }).filter(e => (e.textContent || "").includes(t)).sort((a, b) => (a.textContent || "").length - (b.textContent || "").length)[0]; if (!el) return false; el.click(); return true; })()`);
      await sleep(st.wait ?? 600);
    }
    const file = path.join(OUT, `${sc.name}-${w}x${h}-${theme}.png`);
    await p.shot(file);
    const ov = await p.eval(`(() => { const o = []; for (const e of document.querySelectorAll("body *")) { const b = e.getBoundingClientRect(); if (b.width && (b.right > innerWidth + 1 || b.left < -1) && getComputedStyle(e).position !== "fixed" && !e.closest("[aria-hidden=true],.sr-only")) { o.push((e.className?.baseVal ?? e.className ?? "").toString().slice(0, 40) + "@" + Math.round(b.left) + "-" + Math.round(b.right)); if (o.length > 4) break; } } return o.join(" | "); })()`);
    console.log(path.basename(file), ov ? "OVERFLOW " + ov : "", p.errors().slice(0, 2), process.env.UNK ? await p.eval("JSON.stringify([...new Set(window.__unknown)])") : "");
  } finally { await p.close(); }
}
process.exit(0);
