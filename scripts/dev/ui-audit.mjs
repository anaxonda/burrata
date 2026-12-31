#!/usr/bin/env node
// Cross-layout UI audit: renders scenes at phone/tablet/desktop viewports in dark+light using the ui-shots stub bridge.
//   node scripts/dev/ui-audit.mjs --url http://127.0.0.1:14203 --out DIR [--only a,b] [--vp 390x844,...] [--theme dark] [--layout collapsed|panel]
// Scenes are JSON-ish steps (click/clickText/eval/wait) in ui-audit.scenes.json; `playing:true` injects a playing snapshot + queue.
import { prepareScroll } from "./ui-audit-scroll.mjs";
import fs from "node:fs";
import path from "node:path";
import { session, click } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out", "audit-shots")), URL_BASE = arg("url", "http://127.0.0.1:14203");
const layout = arg("layout", "");
const ONLY = arg("only", "").split(",").filter(Boolean);
const VPS = arg("vp", "390x844,844x390,820x1180,1440x900").split(",").map(s => s.split("x").map(Number));
const THEMES = arg("theme", "dark,light").split(",");
const sleep = ms => new Promise(r => setTimeout(r, ms));
fs.mkdirSync(OUT, { recursive: true });
const playing = (art, longList) => `(() => {
  const ART = ${art ? JSON.stringify("data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#c0472f"/><stop offset="1" stop-color="#1d2f5c"/></linearGradient></defs><rect width="400" height="400" fill="url(#g)"/><circle cx="200" cy="200" r="120" fill="none" stroke="#fff" stroke-width="12"/><text x="200" y="215" font-size="44" text-anchor="middle" fill="#fff" font-family="sans-serif">ART</text></svg>')) : "null"};
  const inv = window.__TAURI__.core.invoke;
  const mk = (i, t, a, al) => ({ id: "q" + i, provider: "local", providerId: "q" + i, sourceUrl: "", artist: a, title: t, album: al, trackNumber: i + 1, durationSeconds: 200 + i * 11, favorite: i === 0, provenance: {}, localAvailability: "available", localPath: "/music/q" + i + ".flac", artworkUrl: ART });
  const queue = [mk(0, "Instant Crush (feat. Julian Casablancas) - Extended Anniversary Mix", "Daft Punk", "Random Access Memories (Deluxe Edition)"), mk(1, "Night Drive", "Aurora Vale", "Glass Harbour"), mk(2, "Glass Harbour", "Aurora Vale", "Glass Harbour"), mk(3, "Paper Moons", "Hollow Pines", "Static Garden"), mk(4, "Slow Bloom", "Copper Lane", "Low Tide")];
  if (${Boolean(longList)}) for (let i = queue.length; i < 50; i++) queue.push(mk(i, "Track " + i, "Aurora Vale", "Glass Harbour"));
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: "q0", entryId: "e0", track: queue[0], candidate: null, queue, queueRevision: 1, queueOffset: 0, queueTotal: queue.length, queueEntryIds: queue.map((_, i) => "e" + i), currentIndex: 0, paused: false, position: 85, duration: 337, volume: 0.8, canSeek: true, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  const hist = queue.map((t, i) => ({ sessionId: "s" + i, id: "h" + i, track: t, provider: "local", playedAt: new Date(Date.UTC(2026, 11, 18, 12, -i)).toISOString(), position: 100, durationSeconds: t.durationSeconds, source: "local" }));
  window.__TAURI__.core.invoke = async (cmd, a) => { const n = cmd === "call_shared_tool" ? a.name : cmd;
    if (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(n)) return null;
    if (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(n)) return snap;
    if (["list_playback_history", "search_playback_history"].includes(n)) return { items: hist, entries: hist, total: hist.length };
    if (n === "list_all_track_bookmarks") return { items: hist.map(({id, track, playedAt}) => ({id, recordingId: track.id, sourceKey: track.id, track, name: track.title, note: "", positionSeconds: 15, createdAt: playedAt, updatedAt: playedAt})), total: hist.length };
    if (n === "notes_list") return { notes: hist.map(({id, track, playedAt}) => ({id, targetKind: "track", targetKey: track.id, targetLabel: track.title, body: "Listen again", createdAt: playedAt, updatedAt: playedAt})), total: hist.length, nextCursor: null };
    if (n === "download_jobs") return { items: hist.map(({id, track, playedAt}) => ({id, track, state: "completed", progress: 100, createdAt: playedAt, outputProfile: "source", candidate: {id, provider: "local", title: track.title, formats: []}})), total: hist.length };
    if (["list_tracks_page", "ui_list_tracks_page"].includes(n) && (a?.arguments ?? a)?.view === "works") return { tracks: queue.map((t,i) => ({...t, provenance: { source: "local file tags", embeddedClassical: { version: 1, work: "Study " + i, movement: t.title, composers: ["Composer " + i] } }})), total: queue.length };
    if (n === "list_library_entity_tracks") return { tracks: queue, total: queue.length };
    if (n === "list_directory_browser_roots") return [{ id: "music", name: "Music", path: "/music" }];
    if (n === "browse_directory_browser") return { rootId: "music", path: "/music", relativePath: "", breadcrumbs: [{ name: "Music", relativePath: "" }], directories: [], files: queue.map(track => ({ track, path: track.localPath, name: track.id + ".flac" })), total: queue.length, offset: 0, limit: 200 };
    if (n === "get_artist_tracks") return { items: queue, source: "MusicBrainz", nextCursor: null, warnings: [] };
    if (n === "get_release_tracks") return queue;
    if (n === "browse_remote_playlist") return { title: "Night Drive", tracks: queue, items: queue, total: queue.length, nextCursor: null };
    return inv(cmd, a); };
})();`;
// Synthetic Library rows for the default 390x844 and 1440x900 audits.
function chapterSongs() {
  const invoke = window.__TAURI__.core.invoke;
  const chapters = ["First light", "Paper moons", "Night train"].map((title, i) => ({
    id: "ch" + i, title, suggestedTrack: { title, artist: "Silver Fen" }, startTime: i * 600, endTime: (i + 1) * 600, confidence: "review",
  }));
  const candidate = { id: "video", provider: "youtube", title: "Harbour radio live session from the old ferry terminal",
    url: "https://www.youtube.com/watch?v=abcdefghijk", chapters, durationSeconds: 1800 };
  const parent = { id: "youtube:video", provider: "youtube", providerId: "video", sourceUrl: candidate.url, artist: "Silver Fen",
    title: candidate.title, favorite: false, durationSeconds: 1800, provenance: { audioCandidate: candidate } };
  const chapter = { ...parent, id: "chapter:youtube:video:ch1", provider: "chapter", providerId: "youtube:video:ch1",
    title: chapters[1].title, album: parent.title, durationSeconds: 600,
    provenance: { audioCandidate: candidate, chapter: { id: "ch1", parentTrackId: parent.id, parentTitle: parent.title, startSeconds: 600 } } };
  const missing = { ...parent, id: "spotify:online", provider: "spotify", providerId: "online", sourceUrl: "", title: "Online copy",
    localAvailability: "missing", durationSeconds: 240, provenance: {} };
  const tracks = [chapter, parent, missing, { ...missing, id: "local:only", provider: "local", providerId: "only", title: "Local copy" }];
  window.__TAURI__.core.invoke = (command, args) => {
    const name = command === "call_shared_tool" ? args.name : command;
    if (["list_tracks_page", "ui_list_tracks_page"].includes(name)) return Promise.resolve({ tracks, total: tracks.length, offset: 0, limit: 200 });
    return invoke(command, args);
  };
}
const scenes = JSON.parse(fs.readFileSync(new URL("./ui-audit.scenes.json", import.meta.url), "utf8"));
let failures = 0, warmed = false;
for (const theme of THEMES) for (const [w, h] of VPS) for (const sc of scenes) {
  if (ONLY.length && !ONLY.includes(sc.name)) continue;
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 || h < 500 }, theme);
  try {
    await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(() => { const inv = window.__TAURI__.core.invoke; window.__TAURI__.core.invoke = async (c, a) => ["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(c === "call_shared_tool" ? a.name : c) ? null : inv(c, a); })()` });
    if (sc.playing || (layout === "panel" && sc.scroll)) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: playing(sc.art, sc.scroll) });
    if (sc.chapterSongs) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(${chapterSongs.toString()})()` });
    if (sc.init) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: sc.init });
    // The first Vite transform can outlast the navigation delay.
    const ready = async () => {
      for (let i = 0; i < 800; i++) {
        if (await p.eval("Boolean(document.querySelector('.app-shell:not([inert])')?.offsetHeight)")) return;
        await sleep(150);
      }
      throw new Error(`App shell missing in ${sc.name}`);
    };
    if (!warmed) {
      await p.goto(URL_BASE + "/");
      await ready();
      warmed = true;
    }
    await p.goto(URL_BASE + (sc.url ?? "/") + (sc.url && theme === "light" ? "?light=1" : "") + (sc.hash ?? ""));
    await ready();
    for (const st of sc.steps) {
      if (st.assert && !await p.eval(st.assert)) {
        console.error(sc.name, w, h, "failed assertion:", st.assert);
        failures++;
      }
      if (st.eval) {
        const v = await p.eval(st.eval);
        if (st.print) console.log("EVAL", JSON.stringify(v));
        if (st.expectAll && (!v || typeof v !== "object" || !Object.values(v).every(Boolean))) {
          failures++;
          console.error(sc.name, "layout check failed", v);
        }
      }
      if (st.click) await p.eval(click(st.click));
      if (st.clickText) await p.eval(`(() => { const t = ${JSON.stringify(st.clickText[1])}; const el = [...document.querySelectorAll(${JSON.stringify(st.clickText[0])})].filter(e => { const b = e.getBoundingClientRect(); return b.width > 0 && b.height > 0 && getComputedStyle(e).visibility !== "hidden"; }).filter(e => (e.textContent || "").includes(t)).sort((a, b) => (a.textContent || "").length - (b.textContent || "").length)[0]; if (!el) return false; el.click(); return true; })()`);
      await sleep(st.wait ?? 600);
    }
    if (layout && w >= 700 && sc.scroll) {
      if (layout === "collapsed") await p.eval(click(".library-sidebar:not(.compact) .rail-toggle"));
      if (layout === "panel") await p.eval(click("footer.player .queue-toggle[aria-pressed=false]"));
      await sleep(400);
    }
    const file = path.join(OUT, `${sc.name}${layout ? "-" + layout : ""}-${w}x${h}-${theme}.png`);
    await ready();
    await p.shot(file);
    const ov = await p.eval(`(() => { const o = []; for (const e of document.querySelectorAll("body *")) { const b = e.getBoundingClientRect(); if (b.width && (b.right > innerWidth + 1 || b.left < -1) && getComputedStyle(e).position !== "fixed" && !e.closest("[aria-hidden=true],.sr-only")) { o.push((e.className?.baseVal ?? e.className ?? "").toString().slice(0, 40) + "@" + Math.round(b.left) + "-" + Math.round(b.right)); if (o.length > 4) break; } } return o.join(" | "); })()`);
    console.log(path.basename(file), ov ? "OVERFLOW " + ov : "", p.errors().slice(0, 2), process.env.UNK ? await p.eval("JSON.stringify([...new Set(window.__unknown)])") : "");
    if (sc.scroll) {
      const status = await p.eval(`(${prepareScroll})(${JSON.stringify(sc.scroll)})`);
      if (status !== "ready") {
        console.warn(sc.name, "scroll audit skipped:", status);
        if (sc.scroll === ".station-history-toolbar" || !status || status === "missing") failures++;
        continue;
      }
      for (const phase of ["pinned", "scrolled", "back"]) {
        await p.eval(`window.auditScroll("${phase}")`);
        await sleep(300);
        const errors = await p.eval(`window.auditMeasure("${phase}")`);
        if (!errors || errors.length) {
          failures++;
          console.error(path.basename(file), phase, errors ?? "measurement failed");
        }
        await ready();
        await p.shot(file.replace(/\.png$/, `-${phase}.png`));
      }
    }
  } finally { await p.close(); }
}
process.exit(failures ? 1 : 0);
