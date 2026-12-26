#!/usr/bin/env node
// Render the real Svelte app in headless Chromium against a stub Tauri bridge (no daemon, no audio, no user data) and
// save screenshots at the standard viewports in dark and light.
//
//   node scripts/dev/ui-shots.mjs --url http://127.0.0.1:14203 --out DIR [--only name,name] [--vp 1640,390] [--theme dark]
//
// Needs a running Vite dev server (`npx vite --configLoader runner --port 14203 --host 127.0.0.1`) or a built dist
// served statically. The stub returns synthetic tracks/albums/playlists only.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const arg = (name, fallback) => { const i = process.argv.indexOf(`--${name}`); return i > 0 ? process.argv[i + 1] : fallback; };
const URL_BASE = arg("url", "http://127.0.0.1:14203");
const OUT = path.resolve(arg("out", "shots"));
const ONLY = arg("only", "")?.split(",").filter(Boolean);
const VPS = arg("vp", "")?.split(",").filter(Boolean);
const THEMES = (arg("theme", "") || "dark,light").split(",");
const PORT = Number(arg("port", 19333));
const sleep = ms => new Promise(r => setTimeout(r, ms));
fs.mkdirSync(OUT, { recursive: true });

const VIEWPORTS = [
  { name: "1365", width: 1365, height: 800, mobile: false },
  { name: "1440", width: 1440, height: 900, mobile: false },
  { name: "950", width: 950, height: 1030, mobile: false },
  { name: "1640", width: 1640, height: 900, mobile: false },
  { name: "760", width: 760, height: 800, mobile: false },
  { name: "390", width: 390, height: 844, mobile: true },
  { name: "844x390", width: 844, height: 390, mobile: true },
];

// Everything the page needs, injected before any script runs.
const stub = (themeName) => `(() => {
  const mk = (i, artist, album) => ({ id: "t" + i, provider: "local", providerId: "t" + i, sourceUrl: "", artist, title: ["Night Drive","Glass Harbour","Paper Moons","Slow Bloom","Static Garden","Low Tide Letters","Red Dragonfly","Copper Rain"][i % 8], album, trackNumber: i + 1, durationSeconds: 180 + i * 7, favorite: i % 3 === 0, provenance: {}, localAvailability: "available", localPath: "/music/t" + i + ".flac", artworkUrl: null, dateAdded: "2026-01-0" + (1 + i % 9) });
  const tracks = Array.from({ length: 40 }, (_, i) => mk(i, ["Aurora Vale","Hollow Pines","Copper Lane"][i % 3], ["Glass Harbour","Static Garden","Low Tide"][i % 3]));
  const settings = { musicDirectory: "/music", theme: "system", compactPlaybackBar: true, playlistMirroringEnabled: false, preferredDownloadSource: "auto", preferredStreamingSource: "auto", ytDlpPath: "yt-dlp", ffmpegPath: "ffmpeg", ffprobePath: "ffprobe", jsRuntimePath: "deno", streamingFallbackEnabled: true, streamingFallbackSources: [], downloadFallbackEnabled: false, downloadFallbackSources: [] };
  const collections = [
    { id: "favorites", name: "Liked Songs", trackCount: 12, durationSeconds: 2400 },
    { id: "downloads", name: "Downloads", trackCount: 4, durationSeconds: 900 },
    { id: "c1", name: "Late night", trackCount: 18, durationSeconds: 4100 },
    { id: "c2", name: "Road trip", trackCount: 32, durationSeconds: 7300 },
    { id: "c3", name: "Deep cuts", trackCount: 5, durationSeconds: 900 },
  ];
  const albums = ["Glass Harbour","Static Garden","Low Tide","Copper Rain","Paper Moons","Night Drive"].map((name, i) => ({ id: "album:" + i, kind: "album", name, artist: ["Aurora Vale","Hollow Pines"][i % 2], trackCount: 8 + i, artworkUrl: null }));
  // Long-title fixtures (overlap regression): the grid must clamp these inside their cards.
  albums.unshift({ id: "album:l1", kind: "album", name: "\u25B6 N'Djila Wa Mudujimu | Lady Aicha & Pisko Crane's Original Fulu Miziki of Kinshasa | Nyege Nyege Tapes", artist: "Lady Aicha & Pisko Crane's Original Fulu Miziki of Kinshasa", trackCount: 9, artworkUrl: null },
    { id: "album:l2", kind: "album", name: "Greatest Hits", artist: "Luisito Ayala Y La Puerto Rican Power", trackCount: 12, artworkUrl: null },
    { id: "album:l3", kind: "album", name: "Single", artist: "Sof\u00EDa Reyes, Jason Derulo, De La Ghetto, Nicky Jam", trackCount: 1, artworkUrl: null });
  const artists = ["Aurora Vale","Hollow Pines","Copper Lane","Silver Fen"].map((name, i) => ({ id: "artist:" + i, kind: "artist", name, trackCount: 20 - i * 3, albumCount: 3 + i, artworkUrl: null }));

  // Catalog artist fixtures: a band with bio, relations and releases (artist page, Overview / Discography).
  const mbArtist = { artist: { provider: "musicbrainz", id: "mb-aurora" }, name: "Aurora Vale", sortName: "Vale, Aurora", artistType: "Group", country: "GB", beginDate: "2009-03-01", endDate: null, disambiguation: "", sourceUrl: "https://musicbrainz.org/artist/mb-aurora", nameAliases: [] };
  const rel = (id, title, year, type, secondary = [], other = null) => ({ release: { provider: "musicbrainz", id }, title, year, releaseDate: year + "-05-01", primaryType: type, secondaryTypes: secondary, trackCount: 10, tracks: [], artworkUrls: [], sourceUrl: "https://musicbrainz.org/release-group/" + id, credits: [other ? { name: other, role: "artist", artist: { provider: "musicbrainz", id: "mb-other" }, sourceUrl: "x" } : { name: "Aurora Vale", role: "artist", artist: mbArtist.artist, sourceUrl: "x" }] });
  const artistReleases = [rel("r1", "Glass Harbour", 2023, "Album"), rel("r2", "Static Garden", 2019, "Album"), rel("r3", "Low Tide", 2014, "Album"), rel("r4", "Night Drive", 2024, "Single"), rel("r5", "Live at the Dock", 2021, "Album", ["Live"]), rel("r6", "Greatest Bits", 2022, "Album", ["Compilation"]), rel("r7", "Shared Bill", 2020, "Album", [], "Hollow Pines")];
  const artistTop = ["Night Drive","Glass Harbour","Paper Moons","Slow Bloom","Static Garden","Low Tide","Copper Rain"].map((title, i) => ({ id: "top" + i, provider: "spotify", providerId: "top" + i, sourceUrl: "", artist: "Aurora Vale", title, album: "Glass Harbour", durationSeconds: 190 + i * 7, favorite: false, provenance: {} }));
  const relItem = (name, role, url, date, description = "") => ({ credits: [{ name: "Aurora Vale", role: "artist", sourceUrl: "" }, { name, role, artist: { provider: "musicbrainz", id: "mb-" + name.toLowerCase().replace(/\W/g, "") }, sourceUrl: url }], description, date, sourceUrl: url });
  const artistRelations = [relItem("Mira Sol", "member", "https://musicbrainz.org/artist/1"), relItem("Mira Sol", "member", "https://www.discogs.com/artist/1"), relItem("Joel Park", "member", "https://musicbrainz.org/artist/2"), relItem("Tess Lund", "member", "https://musicbrainz.org/artist/3", "2009 – 2014"), relItem("Hollow Pines", "collaboration", "https://musicbrainz.org/artist/4"), relItem("Copper Lane", "member of band", "https://musicbrainz.org/artist/5", "", "direction: forward"), relItem("A. Vale", "is person", "https://musicbrainz.org/artist/6")];
  window.__unknown = [];
  const handle = (cmd, args) => {
    switch (cmd) {
      case "search_artists": return { query: args?.query ?? "", page: 1, pageSize: 25, hasMore: false, results: [mbArtist], warnings: [] };
      case "get_artist_profile": return { artist: mbArtist, biography: "Aurora Vale are a British indie group formed in Bristol in 2009. Their debut Glass Harbour (2014) was followed by Static Garden, a record the press called their most confident. They have toured Europe and North America, and the band now records in a converted dockside warehouse.", biographySource: "Wikipedia", biographies: [], images: [], imageUrl: null, genres: ["indie rock", "dream pop"], tags: [], sourceTags: [], aliases: ["Aurora V.", "The Vales"], links: [], topTracks: artistTop, releases: { artist: mbArtist.artist, items: artistReleases, nextCursor: null, sourceCoverage: [], warnings: [] }, discogsAvailable: false, lastfmAvailable: false, sourceCoverage: [], warnings: [] };
      case "get_artist_collaborations": return { artist: mbArtist.artist, items: artistRelations, nextCursor: null, sourceCoverage: [{ provider: "musicbrainz", status: "available", detail: "" }, { provider: "discogs", status: "available", detail: "" }], warnings: [] };
      case "get_artist_releases": return { artist: mbArtist.artist, items: artistReleases, nextCursor: null, sourceCoverage: [], warnings: [] };
      case "get_artist_tracks": return { artist: mbArtist.artist, items: [], source: "MusicBrainz", warnings: [] };
      case "get_artist_top_tracks": return { items: artistTop, nextCursor: null };
      case "catalog_artist_crosswalk": return [];
      case "resolve_artist_biography_entities": return {};
      case "get_factory_reset_status": return { resetId: null, warning: null };
      case "get_settings": return settings;
      case "count_assets": return 40;
      case "get_playlist_artwork": return {};
      case "list_favorite_track_ids": return [];
      case "get_radio_stations": return [{ id: "st1", name: "Radio Paradise \u00B7 Mellow Mix", streamUrl: "http://example.invalid/s", country: "US", description: "Curated mixes", tags: "mellow", codec: "FLAC", custom: false }];
      case "check_library_files": return { missing: [], warnings: [], checked: 0 };
      case "list_collections": return collections;
      case "list_tracks_page": { const o = args?.offset ?? 0, l = args?.limit ?? 200; return { tracks: tracks.slice(o, o + l), total: tracks.length, offset: o, limit: l }; }
      case "list_library_entities": case "ui_list_library_entities": return { entities: args?.kind === "artist" ? artists : albums, items: args?.kind === "artist" ? artists : albums, total: (args?.kind === "artist" ? artists : albums).length, offset: 0, limit: 100 };
      case "get_release_setup": return { setupComplete: true, musicDirectory: "/music", radioRecognition: true, mcpCommand: [], browser: { browsers: [] }, toolPaths: [] };
      case "get_playback_snapshot": case "playback_state": return { queue: [], queueTotal: 0, queueEntryIds: [], index: null, paused: true, position: 0, volume: 0.8, repeat: "off", shuffle: false, offset: 0, limit: 0 };
      case "list_radio_stations": return [{ id: "r1", name: "Radio Paradise", country: "United States", streamUrl: "http://x", faviconUrl: null }, { id: "r2", name: "The North 103.3", country: "United States", streamUrl: "http://y", faviconUrl: null }];
      case "get_sidebar_layout": return { sections: [{ id: "s1", name: "test" }], assignments: { c2: "s1" }, names: {} };
      case "get_playlist_hierarchy": return { folders: [{ id: "f1", name: "zz Sync test", parentId: null, position: 0 }, { id: "f2", name: "nested one", parentId: "f1", position: 0 }], playlists: [{ collectionId: "c1", folderId: "f1", position: 0 }, { collectionId: "c3", folderId: "f2", position: 0 }], orderedRootIds: [] };
      case "remote_status": return { enabled: false };
      case "list_playback_history": case "search_playback_history": return { items: [], total: 0 };
      case "check_dependencies": return [];
      case "library_stats": return { tracks: 40, albums: 6, artists: 4 };
      default:
        if (/^(list|search|get_.*(list|history)|browse)/.test(cmd)) { window.__unknown.push(cmd); return []; }
        window.__unknown.push(cmd);
        return /^(get_backup_playback_restore|migrate_native_playback|take_launch|get_relocate|get_restore)/.test(cmd) ? null : { warnings: [], items: [], tracks: [], missing: [], removed: 0, count: 0 };
    }
  };
  window.__TAURI__ = {
    core: { invoke: async (cmd, args) => { if (cmd === "call_shared_tool") return handle(args.name, args.arguments); return handle(cmd, args); }, convertFileSrc: p => p },
    event: { listen: async () => () => {} },
  };
  localStorage.setItem("burrata.setup.done", "1");
})();`;

class Cdp {
  constructor(ws) { this.ws = ws; this.id = 0; this.pending = new Map(); this.events = []; ws.onmessage = e => { const m = JSON.parse(e.data); if (m.id && this.pending.has(m.id)) { this.pending.get(m.id)(m); this.pending.delete(m.id); } else if (m.method === "Runtime.exceptionThrown") this.events.push(m.params.exceptionDetails.exception?.description?.slice(0, 300) ?? m.params.exceptionDetails.text); }; }
  send(method, params = {}, sessionId) { const id = ++this.id; return new Promise((res, rej) => { this.pending.set(id, m => m.error ? rej(new Error(method + ": " + m.error.message)) : res(m.result)); this.ws.send(JSON.stringify({ id, method, params, sessionId })); }); }
}

const profile = fs.mkdtempSync(path.join(os.tmpdir(), "burrata-shots-"));
// Every run left its browser profile (about 65 MB) in the temp folder. Chromium may still write while it exits: retry.
process.on("exit", () => { try { chrome.kill("SIGKILL"); } catch {} try { fs.rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }); } catch {} });
// A stopped run (timeout, Ctrl+C) must leave through "exit" too, or its browser profile stays behind.
for (const signal of ["SIGTERM", "SIGINT", "SIGHUP"]) process.on(signal, () => process.exit(1));
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => process.exit(1));
const chrome = spawn(process.env.CHROME || "chromium", ["--headless=new", "--no-sandbox", "--disable-gpu", "--hide-scrollbars", `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
process.on("exit", () => chrome.kill());
let version;
for (let i = 0; i < 50 && !version; i++) { try { version = await (await fetch(`http://127.0.0.1:${PORT}/json/version`)).json(); } catch { await sleep(200); } }
if (!version) throw new Error("Chromium did not start");

export async function session(viewport, theme) {
  const ws = new WebSocket(version.webSocketDebuggerUrl);
  await new Promise(r => (ws.onopen = r));
  const cdp = new Cdp(ws);
  let browserContextId, targetId;
  async function close() {
    try {
      if (targetId) await cdp.send("Target.closeTarget", { targetId });
    } finally {
      try {
        if (browserContextId) await cdp.send("Target.disposeBrowserContext", { browserContextId });
      } finally { ws.close(); }
    }
  }
  try {
    ({ browserContextId } = await cdp.send("Target.createBrowserContext", { disposeOnDetach: true }));
    ({ targetId } = await cdp.send("Target.createTarget", { url: "about:blank", browserContextId }));
    const { sessionId } = await cdp.send("Target.attachToTarget", { targetId, flatten: true });
    const s = (method, params) => cdp.send(method, params, sessionId);
    await s("Page.enable"); await s("Runtime.enable");
    await s("Emulation.setDeviceMetricsOverride", { width: viewport.width, height: viewport.height, deviceScaleFactor: 1, mobile: viewport.mobile });
    if (viewport.mobile) await s("Emulation.setTouchEmulationEnabled", { enabled: true });
    await s("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }] });
    await s("Page.addScriptToEvaluateOnNewDocument", { source: stub(theme) });
    return {
      s,
      browserSend: (m, a) => cdp.send(m, a),
      async goto(url) { await s("Page.navigate", { url }); await sleep(2500); if (theme === "light") await this.eval(`document.querySelector('.app-shell')?.classList.add('light')`); },
      async eval(expression) { const r = await s("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true }); return r.result?.value; },
      async shot(file) { const { data } = await s("Page.captureScreenshot", { format: "png" }); fs.writeFileSync(file, Buffer.from(data, "base64")); },
      errors: () => cdp.events,
      close,
    };
  } catch (error) {
    await close();
    throw error;
  }
}

export const click = (sel) => `(() => { const el = [...document.querySelectorAll(${JSON.stringify(sel)})][0]; if (!el) return false; el.click(); return true; })()`;
export const clickText = (sel, text) => `(() => { const el = [...document.querySelectorAll(${JSON.stringify(sel)})].find(e => (e.textContent || e.getAttribute("aria-label") || "").trim().startsWith(${JSON.stringify(text)})); if (!el) return false; el.click(); return true; })()`;

// Each scene is [name, steps]; steps run on a fresh page.
export const SCENES = {
  library: async p => { await p.eval(`localStorage.clear()`); },
};

if (import.meta.url === `file://${process.argv[1]}`) {
  const scenes = JSON.parse(fs.readFileSync(arg("scenes", new URL("./ui-shots.scenes.json", import.meta.url)), "utf8"));
  for (const theme of THEMES) {
    for (const vp of VIEWPORTS) {
      if (VPS?.length && !VPS.includes(vp.name)) continue;
      for (const scene of scenes) {
        if (ONLY?.length && !ONLY.includes(scene.name)) continue;
        const p = await session(vp, theme);
        try {
          await p.goto(URL_BASE + "/");
          for (const step of scene.steps) {
            if (step.eval) { const v = await p.eval(step.eval); if (step.print) console.log("EVAL", JSON.stringify(v)); }
            if (step.click) await p.eval(click(step.click));
            if (step.clickText) await p.eval(clickText(step.clickText[0], step.clickText[1]));
            if (step.contextmenu) await p.eval(`(() => { const el = document.querySelector(${JSON.stringify(step.contextmenu)}); if (!el) return false; const r = el.getBoundingClientRect(); el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 4, clientY: r.bottom })); return true; })()`);
            if (step.press) await p.eval(`document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(step.press)}, bubbles: true }))`);
            // { "scroll": ".track-scroll", "by": 400 } scrolls the first match (or the window) by a pixel amount.
            if (step.scroll) await p.eval(`(() => { const el = document.querySelector(${JSON.stringify(step.scroll)}); if (el) el.scrollTop += ${Number(step.by ?? 400)}; else window.scrollBy(0, ${Number(step.by ?? 400)}); return !!el; })()`);
            if (step.wait) await sleep(step.wait);
          }
          const file = path.join(OUT, `${scene.name}-${vp.name}-${theme}.png`);
          await p.shot(file);
          console.log(file, (await p.eval("JSON.stringify([...new Set(window.__unknown)].slice(0,40))")) ?? "", p.errors().slice(0, 3));
        } finally { await p.close(); }
      }
    }
  }
  process.exit(0);
}
