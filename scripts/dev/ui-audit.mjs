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
const VPS = arg("vp", "320x568,360x760,375x812,390x844,844x390,820x1180,1440x900").split(",").map(s => s.split("x").map(Number));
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
// Shared by the party scenes' init scripts. Browser scenes use real HTTP transport
// against a local fixture. Only owner settings use the desktop bridge.
function auditParty({ owner = false, active = true, delegated = false, speaker = false, connecting = false, skip = "vote", voted = false, own = false, listening = false } = {}) {
  const invoke = window.__TAURI__.core.invoke;
  const names = ["Ann", "Jo", "Mika"];
  const guests = names.map((name, i) => ({ name, id: "member" + i, connected: true, pending: i + 1, adds: i + 4, joinedAt: Date.now() / 1000 - 3600 + i * 60 }));
  const titles = ["The Long Way Home (Live at the Glass Harbour Observatory)", "Slow Bloom", "Night Drive", "Tide Table", "Copper Rain", "Sunday at the Station", "Long Shadows", "Paper Moons", "Static Garden", "Twelve Windows", "Across the Sound", "Lights on the Water", "Last Train to North Pier"];
  const cover = i => "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400"><rect width="400" height="400" fill="hsl(${i*68+216} 44% 29%)"/><circle cx="${130+i%4*42}" cy="168" r="116" fill="#f4a875"/><path d="M0 225L400 156V400H0" fill="#143c4c"/><path d="M0 306L400 209V400H0" fill="#276475"/><text x="26" y="365" font-family="sans-serif" font-size="26" fill="white">GLASS HARBOUR</text></svg>`);
  const tracks = titles.map((title, i) => ({ id: "deezer:" + (100+i), providerId: String(100+i), provider: "deezer", title,
    artist: ["Aurora Vale", "Hollow Pines", "Copper Lane"][i%3], album: "Glass Harbour", durationSeconds: 242+i, artworkUrl: cover(i), provenance: {} }));
  const rows = tracks.map((track, i) => ({ entryId: "entry" + i, track, addedBy: names[(i+2)%3], own: i%3 === 1 }));
  const settings = { hostName: "Glass Harbour · Friday night", sharing: { savedMusic: true, playlists: 2 }, queueLimit: 5, allowPlayNext: true,
    skipMode: skip, voteThreshold: 2, rateLimitSeconds: 15, lyrics: true, catalogPages: true, pauseControl: "everyone", aiMatching: false, explicitFilter: true };
  const roles = { isHost: delegated || owner, hostName: delegated ? "Ann" : "Lena", speakerName: "Living room", isSpeaker: speaker, pending: delegated };
  const state = { active, speakerAvailable: speaker, partyName: settings.hostName, roles, settings, guests: 3, connected: 3, status: "playing",
    nowPlaying: { ...rows[0], position: 68, duration: 242 }, queue: rows.slice(1), queueTotal: 12,
    history: rows.slice(0, 5).map(r => ({ ...r.track, addedBy: r.addedBy })),
    skip: { mode: skip, votes: 1, needed: 2 },
    you: { name: "Ann", queued: 4, limit: 5, canAdd: true, nextAddInSeconds: 0, votedToSkip: voted },
    capabilities: { version: 1, savedLibrary: true, playlists: 2, sources: ["deezer","discogs","musicbrainz"], catalogPages: true, lyrics: true,
      add: true, playNext: true, pause: true, skip, removeOwn: true, manageParty: delegated } };
  if (!own) state.queue.reverse();
  const link = { display: "TIDE 4382", code: "TIDE4382", link: "https://music.example/#party=TIDE4382", expiresAt: Date.now()/1000+7200 };
  const defaults = { ...settings, hostName: "Lena’s party", queueLimit: 3, allowPlayNext: false, sharing: { savedMusic: false, playlists: 0 } };
  const artist = { provider: "musicbrainz", id: "mb-aurora" };
  const release = { release: { provider: "discogs", id: "123" }, title: "Glass Harbour at the Observatory on a Long Winter Night", sourceUrl: "https://www.discogs.com/release/123",
    format: "Vinyl, LP, Album", artworkUrl: cover(0), tracks: [], credits: [{ name: "Aurora Vale", artist, role: "artist credit", sourceUrl: "https://musicbrainz.org/artist/mb-aurora" }] };
  const answer = async (name, args) => {
    switch (name) {
      case "get_network_share": return { enabled: true, acknowledged: true, running: true, port: 9731, url: "https://music.example", clients: [], party: state.active, tls: { state: "ready" } };
      case "get_device_sync_status": return { peers: [], incoming: [], outgoing: [], connections: [], trash: [] };
      case "get_guest_access": return { libraryAccessVersion: 1, policy: null, guests, link: "https://music.example/#guest", admission: { code: null, expiresAt: null } };
      case "get_party": return state.active ? { ...state, partyId: "night", defaults, guests, link } : { active: false, defaults, settings: defaults };
      case "get_party_state": if (connecting) return new Promise(() => {}); if (state.offline) throw new TypeError("Failed to fetch"); return state;
      case "party_control": return { ...roles, partyId: "night", revision: 12, actor: "member0", members: guests, request: delegated ? "member2" : null, playback: state, output: { remote: true }, settings, link };
      case "get_my_permissions": return { kind: "guest", permissions: { searchOnline: true, beats: true, library: { mode: "all" }, playback: "none", browserPlaylists: true, editPlaylists: { mode: "none" }, spotify: "off", youtube: "off" } };
      case "list_collections": case "list_playlists": return ["By the water", "Late nights at the Glass Harbour Observatory"].map((name,i) => ({ id: "c"+i, name, trackCount: 12, durationSeconds: 2964, artworkUrl: cover(i) }));
      case "ui_list_tracks_page": case "list_tracks_page": case "get_release_tracks": return { tracks: tracks.slice(1), total: 12, offset: 0, limit: 50 };
      case "get_release_editions": case "catalog_artist_suggestions": case "catalog_search_release_links": return [];
      case "get_artist_profile": {
        const profile = await invoke(name, args);
        return { ...profile, imageUrl: cover(0), artist: { ...profile.artist, name: "Aurora Vale and the Glass Harbour Orchestra" } };
      }
      case "get_artist_tracks": return { artist, items: tracks, warnings: [] };
      case "get_lyrics": return { status: "synced", provider: "lrclib", lines: [
        "The lighthouse counts the hours", "On the windows of the train", "We took the long way home",
        "To see the sea again", "A paper moon above us", "And the tide beneath the pier",
        "I still hear the station bells", "Whenever you are near",
      ].map((text, i) => ({ text, timeSeconds: 36 + i * 10 })) };
      case "search_source": {
        const sourceId = args.sourceIds[0];
        const results = sourceId === "discogs" ? [{ id: "discogs:123", kind: "album", sourceId, title: release.title, url: release.sourceUrl, artworkUrl: cover(0), data: release }] :
          sourceId === "deezer" ? tracks.filter(t => t.artist === "Aurora Vale").map(track => ({ sourceId, kind: "track", id: track.id, title: track.title, subtitle: track.artist, artworkUrl: track.artworkUrl, track })) : [];
        return { sourceId, results, complete: true, warnings: [] };
      }
      default: return invoke(name, args);
    }
  };
  window.auditPartyState = state;
  window.auditPartyControl = async (action, selector) => {
    const direct = document.querySelector(selector);
    if (direct) return direct.click();
    document.querySelector("footer.player .player-overflow-trigger")?.click();
    await new Promise(requestAnimationFrame);
    document.querySelector(`.player-overflow-item[data-action="${action}"]`)?.click();
  };
  if (owner) {
    window.__TAURI__.core.invoke = (cmd, args) => cmd === "call_shared_tool" ? answer(args.name,args.arguments) : answer(cmd,args);
    return;
  }
  delete window.__TAURI__;
  window.EventSource = class extends EventTarget { close() {} };
  window.fetch = async (url, init) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/v1/web/session") return Response.json({ role: "guest", party: !listening, hostId: "night", displayName: "Ann", tier: "read", name: "Browser" });
    if (path !== "/v1/call") return Response.json({});
    const call = JSON.parse(init.body);
    return Response.json({ structuredContent: { result: await answer(call.name, call.arguments) } });
  };
}

// Wait through lazy imports and startup reads. A selector alone can match a hidden page.
async function visible(p, selector, text = "", inViewport = true) {
  const check = `[...document.querySelectorAll(${JSON.stringify(selector)})].some(el => {
    const b = el.getBoundingClientRect();
    return b.width && b.height && getComputedStyle(el).visibility !== "hidden"
      && (!${inViewport} || (b.bottom > 0 && b.top < innerHeight && b.right > 0 && b.left < innerWidth))
      && el.textContent.includes(${JSON.stringify(text)});
  })`;
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await p.eval(check)) return;
    await sleep(100);
  }
  throw new Error("Missing visible " + selector + " " + text);
}

// Serialized into the guest page. Removing the actual trigger also disables :has() layout rules.
function partyPlacement(scene, pinned) {
  const rect = el => el.getBoundingClientRect();
  const phone = document.querySelector(".app-shell.phone");
  const buttons = [...document.querySelectorAll(".party-button")].filter(el => {
    const b = rect(el);
    return b.width && b.bottom > 0 && b.top < innerHeight && getComputedStyle(el).visibility !== "hidden";
  });
  if (buttons.length !== 1) return "Expected one visible Party button";
  const button = buttons[0], box = rect(button);
  if (phone && (box.width < 44 || box.height < 44)) return "Party target too small";
  if (![box.left + 2, box.right - 2].every(x => button.contains(document.elementFromPoint(x, box.top + box.height / 2)))) return "Party covered";
  const header = button.closest("header, .library-topbar, .search-form, [data-hero-row], .phone-playlists-header") || button.parentElement;
  const hero = phone && scene.partyHero && button.closest(".hero-back");
  const art = hero && header.querySelector(".portrait, .playlist-hero-cover");
  const title = hero && header.querySelector(".artist-name, .playlist-hero-name");
  const cover = art && rect(art);
  const height = rect(header).height;
  const titleHeight = title ? rect(title).height : 0;
  const marker = document.createComment("Party");
  button.replaceWith(marker);
  const without = rect(header).height;
  const plainCover = art && rect(art);
  const wrap = title ? titleHeight - rect(title).height : 0;
  marker.replaceWith(button);
  if (hero && (!cover?.width || !cover.height || ["width", "height", "left", "top"].some(key => Math.abs(cover[key] - plainCover[key]) > 0.1))) return "Party changed hero artwork";
  // A taller title can use some of the space already occupied by the cover.
  if (height < without || height - without > Math.max(0, wrap)) return "Party changed header height from " + without + " to " + height;
  const sameLine = other => Math.abs(box.top + box.height / 2 - other.top - other.height / 2) <= 2;
  const gear = document.querySelector(phone ? ".phone-home-settings" : ".library-sidebar:not(.compact) .header-settings");
  if (phone && !phone.classList.contains("phone-landscape") && scene.name === "party-guest-home" && !gear?.getClientRects().length) return "Missing Library Settings";
  if (gear?.getClientRects().length) {
    const gap = rect(gear).left - box.right;
    if (button.nextElementSibling !== gear || gap < 0 || gap > 8 || !sameLine(rect(gear))) return "Party must sit immediately left of Settings";
  } else if (!phone && (!button.matches("main > header > .party-button") || !sameLine(rect(header.querySelector(".navigation-controls"))))) {
    return "Party missing from the navigation row";
  }
  if (phone && scene.partyHero) {
    const stickyAlbum = phone.classList.contains("phone-landscape") && innerWidth >= 700 && scene.partyHero === ".album-filter-bar";
    const row = pinned && !stickyAlbum ? "[data-hero-row][data-pinned]" : ".hero-back";
    if (!button.closest(row) || !sameLine(rect(button.closest(row).querySelector(".mobile-list-back")))) return "Party must share the Back row";
    if (hero && Math.abs(rect(header).right - box.right) > 5) return "Party missing from the top right";
    const field = phone.querySelector(scene.partyHero + " .list-header-filter");
    const icon = field?.querySelector(".filter-funnel svg");
    const input = field?.querySelector("input");
    if (!icon?.checkVisibility({ opacityProperty: true, visibilityProperty: true }) || !rect(icon).width || !rect(icon).height) return "Missing filter icon";
    const bounds = rect(field);
    if (bounds.left < 0 || bounds.right > innerWidth) return "Filter outside viewport";
    if (!input || !rect(input).width || rect(icon).left < bounds.left || rect(icon).right > rect(input).left || rect(input).left - bounds.left < 12) return "Filter text needs space after the icon";
  }
  for (const item of header.querySelectorAll("h1, h2, button, input, summary, [role=tab]")) {
    if (item === button || item.contains(button)) continue;
    const b = rect(item);
    if (b.width && b.height && b.right > box.left && b.left < box.right && b.bottom > box.top && b.top < box.bottom) return "Party overlaps " + item.className;
  }
  return "ok";
}

async function checkParty(p, sc, pinned = false) {
  const result = await p.eval(`(${partyPlacement})(${JSON.stringify(sc)}, ${pinned})`);
  if (result !== "ok") throw new Error(result || "Party layout measurement failed");
}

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
  if (w === 375 && !arg("vp", "") && !sc.name.startsWith("party-guest-")) continue;
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 || h < 500 }, theme);
  try {
    await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(() => { const inv = window.__TAURI__.core.invoke; window.__TAURI__.core.invoke = async (c, a) => ["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(c === "call_shared_tool" ? a.name : c) ? null : inv(c, a); })()` });
    if (sc.playing || (layout === "panel" && sc.scroll)) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: playing(sc.art, sc.scroll) });
    if (sc.init) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: sc.init.startsWith("auditParty(") ? `window.auditParty = ${auditParty.toString()}; ${sc.init}` : sc.init });
    if (sc.chapterSongs) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(${chapterSongs.toString()})()` });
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
    if (sc.heading) {
      await visible(p, ".app-shell[aria-busy=false]", "", false);
      if (sc.name.startsWith("party-host-")) {
        await visible(p, "#devices-sharing-title", "Devices & Sharing", false);
        await p.eval("document.querySelector('#devices-sharing-title').closest('details').open = true");
        await visible(p, "#guest-permissions:not(:disabled)", "", false);
        await p.eval("document.querySelector('#guests-parties-title').scrollIntoView({block:'center'})");
        await sleep(400);
      } else if (sc.partyHero && sc.steps[0]?.click) {
        await visible(p, sc.steps[0].click, "", false);
      } else if (sc.name.startsWith("party-guest-")) {
        await visible(p, ".party-button");
      }
    }
    for (const st of sc.steps) {
      if (st.click?.startsWith(".permission-tabs")) await visible(p, st.click);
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
    if (sc.heading) {
      await visible(p, ...sc.heading);
      if (sc.expectVisible) await visible(p, sc.expectVisible);
      if (sc.name.startsWith("party-guest-") && !await p.eval('!!document.querySelector(".np-open, dialog[open], .party-ended")')) {
        await visible(p, ".party-button");
        await checkParty(p, sc);
      }
      if (sc.expectAbsent && await p.eval(`!!document.querySelector(${JSON.stringify(sc.expectAbsent)})`)) {
        throw new Error("Unexpected element " + sc.expectAbsent);
      }
    }
    const file = path.join(OUT, `${sc.name}${layout ? "-" + layout : ""}-${w}x${h}-${theme}.png`);
    await ready();
    await p.shot(file);
    const ov = await p.eval(`(() => { const o = []; for (const e of document.querySelectorAll("body *")) { const b = e.getBoundingClientRect(); if (b.width && (b.right > innerWidth + 1 || b.left < -1) && getComputedStyle(e).position !== "fixed" && !e.closest("[aria-hidden=true],.sr-only")) { o.push((e.className?.baseVal ?? e.className ?? "").toString().slice(0, 40) + "@" + Math.round(b.left) + "-" + Math.round(b.right)); if (o.length > 4) break; } } return o.join(" | "); })()`);
    console.log(path.basename(file), ov ? "OVERFLOW " + ov : "", p.errors().slice(0, 2), process.env.UNK ? await p.eval("JSON.stringify([...new Set(window.__unknown)])") : "");
    const partyScroll = sc.partyHero && await p.eval('!!document.querySelector(".app-shell.phone")');
    if (sc.scroll || partyScroll) {
      const status = await p.eval(`(${prepareScroll})(${JSON.stringify(sc.scroll || sc.partyHero)})`);
      if (status !== "ready") {
        console.warn(sc.name, "scroll audit skipped:", status);
        if (partyScroll || sc.scroll === ".station-history-toolbar" || !status || status === "missing") failures++;
        continue;
      }
      for (const phase of ["pinned", "scrolled", "back"]) {
        await p.eval(`window.auditScroll("${phase}")`);
        await sleep(300);
        if (partyScroll) await checkParty(p, sc, phase !== "back");
        const errors = await p.eval(`window.auditMeasure("${phase}")`);
        if (!errors || errors.length) {
          failures++;
          console.error(path.basename(file), phase, errors ?? "measurement failed");
        }
        await ready();
        await p.shot(file.replace(/\.png$/, `-${phase}.png`));
      }
    }
  } catch (error) { failures++; console.error(sc.name, w, h, theme, error); } finally { await p.close(); }
}
process.exit(failures ? 1 : 0);
