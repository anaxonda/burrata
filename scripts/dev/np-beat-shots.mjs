#!/usr/bin/env node
// Beat views (Pulse / Beat ring / Grid strip) screenshots over a stub playing track with BPM, beat grid, key, cover and waveform.
//   node scripts/dev/np-beat-shots.mjs --url http://127.0.0.1:14203 --out DIR [--look a|b|c] [--cover warm|cool|bright] [--placement artwork|screen]
//        [--sizes 1640x900,1140x500,390x844] [--themes dark,light] [--effects pulse,ring,grid] [--strength strong] [--beat 82] [--record 1]
//        [--bg ambient|black] [--lyrics 1] [--display 1] [--party 1] [--place bar|across|full] [--vertical top|centre|bottom] [--eval JS]
//        [--measure 15]   (main-thread busy % over N seconds with the effects running live, no freeze)
// The beat is frozen (globalThis.__burrataBeatFreeze) so every shot shows the same moment: beat N plus 40 ms.
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out", "beat-shots"));
const URL_BASE = arg("url", "http://127.0.0.1:14203");
const sizes = arg("sizes", "1640x900,1140x500,390x844").split(",").map(s => s.split("x").map(Number));
const themes = arg("themes", "dark,light").split(",");
const LOOK = arg("look", "a"), COVER = arg("cover", "warm"), PLACEMENT = arg("placement", "artwork");
const effects = arg("effects", "pulse,ring").split(",").filter(Boolean), STRENGTH = arg("strength", "strong");
const GRIDBAR = arg("gridbar", "1") === "1", ZOOM = arg("zoom", "12"), REVEALED = arg("revealed", "0") === "1", HOVER = arg("hover", "0") === "1", LABEL = arg("label", "none"), PLACE = arg("place", "bar"), IDLE = arg("idle", "0") === "1", TOUCH = arg("touch", "0") === "1", SLIM = arg("slim", "1"), SNAP = arg("snap", "0");
const PARTY = arg("party", "") === "1";
const NOGRID = arg("nogrid", "") === "1"; // no stored beat grid and no live BPM: the real "no beat info" case
const BEAT = Number(arg("beat", "82")), RECORD = arg("record", "0") === "1", MEASURE = arg("measure", "");
const TAG = arg("tag", `${COVER}-z${ZOOM}${REVEALED ? "-revealed" : ""}${HOVER ? "-hover" : ""}${LABEL === "cover" ? "-label" : ""}${PLACE === "across" ? "-across" : ""}${IDLE ? "-idle" : ""}${TOUCH ? "-touch" : ""}${RECORD ? "-record" : ""}`);
const BPM = 124, FIRST_MS = 480, PERIOD = 60000 / BPM;
const freezeSec = (FIRST_MS + BEAT * PERIOD + 40) / 1000;
fs.mkdirSync(OUT, { recursive: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));

// Two synthetic covers: a warm sunset and a cool teal night. SVG data URLs: no network, no user data.
const svg = (inner) => "data:image/svg+xml;utf8," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="600" height="600" viewBox="0 0 600 600">${inner}</svg>`);
const COVERS = {
  warm: svg(`<defs><linearGradient id="g" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#2b1055"/><stop offset=".55" stop-color="#d4456b"/><stop offset="1" stop-color="#ffb35c"/></linearGradient></defs><rect width="600" height="600" fill="url(#g)"/><circle cx="300" cy="360" r="130" fill="#ffd88a"/><rect y="400" width="600" height="200" fill="#1a0b2e" opacity=".85"/>`),
  cool: svg(`<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#04202e"/><stop offset=".6" stop-color="#0e6b7a"/><stop offset="1" stop-color="#7fe0d0"/></linearGradient></defs><rect width="600" height="600" fill="url(#g)"/><circle cx="200" cy="200" r="90" fill="#e9fffb" opacity=".85"/><path d="M0 460 Q150 380 300 450 T600 420 V600 H0Z" fill="#021a22" opacity=".8"/>`),
};
// Bright busy cover (white, yellow and cyan shapes with a few dark accents): the hard case for lines drawn over the artwork.
COVERS.bright = svg(`<rect width="600" height="600" fill="#fdfbf4"/><circle cx="170" cy="190" r="150" fill="#ffe14d"/><rect x="300" y="60" width="240" height="240" fill="#7fe8ff"/><path d="M0 420 L300 330 L600 440 V600 H0Z" fill="#f6f6f6"/><circle cx="430" cy="470" r="80" fill="#ffffff"/><rect x="60" y="360" width="120" height="30" fill="#222" opacity=".85"/><rect x="380" y="400" width="30" height="120" fill="#e8344c" opacity=".9"/>`);
const grid = { version: 1, firstBeatMs: FIRST_MS, beatsPerBar: 4, downbeatOffsetMs: FIRST_MS, downbeatConfidence: 0.8, beatCount: 700, sections: [{ startMs: FIRST_MS, bpm: BPM }] };
const playing = `(() => {
  const inv = window.__TAURI__.core.invoke;
  const track = { id: "np1", provider: "local", providerId: "np1", sourceUrl: "", artist: "Aurora Vale", title: "Glass Harbour", album: "Night Drive", trackNumber: 5, durationSeconds: 337, favorite: false, ${NOGRID ? "" : `bpm: ${BPM},`} key: "Am",
    provenance: ${NOGRID ? "{}" : `{ bpmAnalysis: { source: "decoded audio", status: "complete", bpm: ${BPM}, confidence: 0.86, beatGrid: ${JSON.stringify(grid)} } }`}, localAvailability: "available", localPath: "/music/np1.flac", artworkUrl: ${JSON.stringify(COVERS[COVER])} };
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: "np1", entryId: "e1", track, candidate: null, queue: [track], queueRevision: 1, queueOffset: 0, queueTotal: 1, queueEntryIds: ["e1"], currentIndex: 0, paused: false, position: ${freezeSec}, duration: 337, volume: 0.8, canSeek: true, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  // Synthetic waveform: sections (quiet intro, build, drop) with a kick on every beat, 4096 bins like the real command.
  const bins = Array.from({ length: 4096 }, (_, i) => { const t = i * 337 / 4096, sec = t < 24 ? 0.35 : t < 60 ? 0.6 : t < 90 ? 0.95 : t < 110 ? 0.5 : 0.9; const beat = ((t - 0.48) / (60 / ${BPM})) % 1, kick = Math.exp(-Math.max(0, beat) * 5); const a = Math.min(1, sec * (0.38 + 0.62 * kick) * (0.85 + 0.15 * Math.sin(t * 7.3))); return { min: -a * 0.96, max: a }; });
  window.__TAURI__.core.invoke = async (cmd, a) => (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(cmd)) ? null
    : cmd === "list_track_bookmarks" ? [48, 131, 214, 268].map((t, i) => ({ id: "b" + i, recordingId: null, sourceKey: "k", track, positionSeconds: t, name: "Mark " + (i + 1), note: "", createdAt: "2026-01-01T00:00:00Z" }))
    : cmd === "get_current_track_lyrics" ? { status: "synced", provider: "lrclib", sourceHash: "shots", lines: ["Glass harbour at the end of the night", "Lanterns on the water, slow and white", "We were drifting where the tide runs thin", "Every window holds a different light", "Hold the line, the morning's coming in", "Carry me across the quiet bay", "Salt and neon on the tired skin", "Let the engines hum the dark away", "Glass harbour, glass harbour", "Take me home the long way"].map((text, i) => ({ id: "l" + i, timeSeconds: i * 8 + 4, text })) }
    : cmd === "get_party" ? ${PARTY ? `{ active: true, connected: 7, partyName: "Lena's party", settings: {}, skip: { mode: "vote", votes: 1, needed: 3 }, queue: [1, 2, 3, 4].map(i => ({ entryId: "q" + i, track: { id: "q" + i, title: ["Slow Bloom", "Copper Rain", "Paper Moons", "Static Garden"][i - 1], artist: "Hollow Pines" }, addedBy: ["Ana", "Ben", "Ana", "Cy"][i - 1] })), nowPlaying: { entryId: "e1", track, addedBy: "Ana", position: ${freezeSec}, duration: 337, paused: false }, link: { code: "A", display: "A", url: null, link: "https://burrata.example/#party=A", qrSvg: '<svg viewBox="0 0 29 29" xmlns="http://www.w3.org/2000/svg"><rect width="29" height="29" fill="#fff"/>' + Array.from({ length: 160 }, (_, k) => { const x = (k * 7) % 25 + 2, y = (k * 13) % 25 + 2; return (k % 3 ? '<rect x="' + x + '" y="' + y + '" width="1.3" height="1.3"/>' : ""); }).join("") + '<rect x="2" y="2" width="7" height="7" fill="none" stroke="#000"/><rect x="20" y="2" width="7" height="7" fill="none" stroke="#000"/><rect x="2" y="20" width="7" height="7" fill="none" stroke="#000"/></svg>', expiresAt: 0 } }` : "null"}
    : cmd === "get_playback_waveform" ? { generation: 1, durationSeconds: 337, bins, observedFraction: 1, continuousFromZero: true, observedEndSeconds: 337, complete: true }
    : (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(cmd) || ["get_playback_snapshot", "migrate_native_playback"].includes(a?.name)) ? snap : inv(cmd, a);
})();`;
const setting = (effect) => effects.includes(effect) ? (effect === "pulse" && STRENGTH === "strong" ? "subtle" : STRENGTH) : "off";
const prefs = `localStorage.setItem("burrata.np-beat-pulse.v1", "${setting("pulse")}"); localStorage.setItem("burrata.np-beat-ring.v1", "${setting("ring")}"); localStorage.setItem("burrata.np-grid-placement.v1", "${PLACE}"); localStorage.setItem("burrata.np-grid-vertical.v1", "${arg("vertical", "bottom")}"); localStorage.setItem("burrata.np-record-label.v1", "${LABEL}"); localStorage.setItem("burrata.np-beat-gridbar.v1", "${GRIDBAR && !IDLE ? "1" : "0"}"); localStorage.setItem("burrata.np-slim-keep.v1", "1"); localStorage.setItem("burrata.np-beat-zoom.v1", "${ZOOM}"); localStorage.setItem("burrata.np-slim-seek.v1", "${SLIM}"); localStorage.setItem("burrata.np-beat-snap.v1", "${SNAP}");
  localStorage.setItem("burrata.np-artwork-style.v1", "${RECORD ? "record" : "square"}"); localStorage.setItem("burrata.np-bg-movement.v1", "${arg("move", "still")}"); localStorage.setItem("burrata.np-background.v1", "${arg("bg", "ambient")}"); localStorage.setItem("burrata.np-side-lyrics.v1", "${arg("lyrics", "") === "1" ? "1" : "0"}");
  ${arg("waveform", "") ? 'localStorage.setItem("burrata.waveform-enabled.v1", "true");' : ""}
  ${MEASURE ? "" : `globalThis.__burrataBeatFreeze = ${freezeSec};`}`;
for (const theme of themes) for (const [w, h] of sizes) {
  const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 || (w > h && h < 600) }, theme);
  await p.s("Page.addScriptToEvaluateOnNewDocument", { source: prefs + playing });
  await p.goto(URL_BASE + "/");
  const desktop = w > 700 && h >= 600;
  for (let i = 0; i < 12 && arg("nonp", "") !== "1"; i++) {
    await p.eval(desktop ? `document.querySelector('footer.player button[aria-label="Full-screen Now Playing"]:not(:disabled)')?.click() ?? false` : `document.querySelector("footer.player .now-playing-open:not(:disabled)")?.click()`);
    await sleep(600);
    if (await p.eval(`Boolean(document.querySelector(".now-playing-view"))`)) break;
  }
  await sleep(2800);
  if (arg("nonp", "") !== "1" && !(await p.eval(`Boolean(document.querySelector(".now-playing-view"))`))) { console.error(`FAIL: Now Playing did not open at ${w}x${h} ${theme} (server down?)`); process.exitCode = 1; await p.close(); continue; }
  if (TOUCH) { await p.eval(`(() => { const g = document.querySelector(".bgs-grid"); const o = { pointerType: "touch", pointerId: 7, clientX: 180, clientY: 500, bubbles: true }; g.dispatchEvent(new PointerEvent("pointerdown", o)); g.dispatchEvent(new PointerEvent("pointerup", o)); })()`); await sleep(400); }
  if (IDLE) { await sleep(5500); }
  if (HOVER && desktop) { await p.s("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(w / 2), y: h - 90, pointerType: "mouse" }); await sleep(500); }
  if (REVEALED) { if (desktop) await p.s("Input.dispatchMouseEvent", { type: "mouseMoved", x: Math.round(w / 2), y: h - 20, pointerType: "mouse" }); else await p.eval(`document.querySelector(".bgs .g-cur")?.click()`); await sleep(700); }
  if (arg("lyrics", "") === "1") { await p.eval(`document.querySelector(".lyrics-open")?.click()`); await sleep(900); }
  if (PARTY) { await p.eval(`window.dispatchEvent(new CustomEvent("burrata:open-kiosk"))`); await sleep(1500); }
  if (arg("partycheck", "") === "1") {
    // Layout assertions on the party screen: no two of these boxes may overlap; afterwards leaving for Settings must unmount the whole layer.
    await sleep(800);
    await p.s("Input.dispatchMouseEvent", { type: "mouseMoved", x: 40, y: 40, pointerType: "mouse" }); await sleep(400);
    const boxes = await p.eval(`(() => { const r = (sel) => { const e = document.querySelector(sel); if (!e) return null; const b = e.getBoundingClientRect(); return b.width && b.height ? { l: b.left, t: b.top, r: b.right, b: b.bottom } : null; };
      return JSON.stringify({ name: r('[data-testid=kiosk-name]'), controls: r('[data-testid=party-controls]'), join: r('[data-testid=kiosk-join]'), next: r('[data-testid=kiosk-next]'), cover: r('.bv-frame') || r('.hero-art'), title: r('.recording h1'), toast: r('.notification-stack .banner') }); })()`);
    const bx = JSON.parse(boxes);
    const hit = (a, b) => a && b && a.l < b.r - 1 && b.l < a.r - 1 && a.t < b.b - 1 && b.t < a.b - 1;
    const pairs = [["name", "controls"], ["controls", "join"], ["name", "join"], ["controls", "next"], ["join", "next"], ["toast", "name"], ["toast", "controls"], ["cover", "title"]];
    const bad = pairs.filter(([a, b]) => hit(bx[a], bx[b]));
    console.log(`partycheck ${w}x${h}: ${bad.length ? "OVERLAP " + bad.map(x => x.join("/")).join(", ") : "no overlaps"}`, boxes);
    if (bad.length) process.exitCode = 1;
    await p.eval(`window.dispatchEvent(new CustomEvent("burrata:test-nav"));`);
    await p.eval(`(() => { const b = [...document.querySelectorAll("button, a")].find(e => /^settings$/i.test((e.getAttribute("aria-label") || e.textContent || "").trim())); b?.click(); })()`); await sleep(1200);
    const left = await p.eval(`document.querySelectorAll('[data-testid=party-layer], [data-testid=kiosk-name], [data-testid=kiosk-join], [data-testid=kiosk-next]').length`);
    console.log(`partycheck ${w}x${h}: after navigating away, party elements in document = ${left}`);
    if (left) process.exitCode = 1;
  }
  if (arg("display", "")) {
    // Open the Display menu: desktop corner button, phone via the player ⋯ menu ("Display…").
    if (desktop) await p.eval(`document.querySelector(".fullscreen-corner .display-button")?.click()`);
    else { await p.eval(`document.querySelector("footer.player .player-overflow-trigger")?.click()`); await sleep(500); await p.eval(`[...document.querySelectorAll("button")].find(b => /^Display/.test(b.textContent.trim()))?.click()`); }
    await sleep(700);
  }
  if (arg("inject", "")) await p.eval(`(() => { const st = document.createElement("style"); st.textContent = ${JSON.stringify(arg("inject", ""))}; document.head.append(st); })()`);
  if (arg("eval", "")) console.log("eval", await p.eval(arg("eval", "")));
  if (MEASURE) {
    await p.s("Page.bringToFront").catch(() => {}); await p.s("Emulation.setFocusEmulationEnabled", { enabled: true }).catch(() => {}); await sleep(500);
    await p.s("Performance.enable");
    if (arg("throttle", "")) await p.s("Emulation.setCPUThrottlingRate", { rate: Number(arg("throttle")) });
    const all = async () => Object.fromEntries((await p.s("Performance.getMetrics")).metrics.map(x => [x.name, x.value])); const task = async () => (await all()).TaskDuration ?? 0; const a0 = await all();
    console.log("probe", await p.eval(`JSON.stringify({cur: document.querySelector(".g-cur")?.textContent, tl: document.querySelector(".g-trackline")?.style.transform, np: Boolean(document.querySelector(".now-playing-view")), hidden: document.hidden, vis: document.visibilityState, bgs: document.querySelector(".bgs")?.className, anims: document.getAnimations().length, stack: document.elementsFromPoint(420, 600).map(e => e.tagName + "." + (e.className?.baseVal ?? e.className) + "|" + getComputedStyle(e).backgroundImage.slice(0, 60) + "|" + getComputedStyle(e).boxShadow.slice(0, 60)).slice(0, 8), shell: document.querySelector(".app-shell")?.className.slice(0,200)})`));
    const secs = Number(MEASURE) || 15, t0 = await task();
    // Process CPU (renderer + GPU/compositor + browser) from /proc and rAF frames/s, over the same window.
    const cpuOf = (pid) => { try { const f = fs.readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" "); return Number(f[11]) + Number(f[12]); } catch { return 0; } };
    const procs = (await p.browserSend("SystemInfo.getProcessInfo")).processInfo ?? [];
    const c0 = Object.fromEntries(procs.map(x => [x.id, cpuOf(x.id)]));
    await p.eval(`globalThis.__rafN = 0; (function f(){ globalThis.__rafN++; requestAnimationFrame(f); })()`);
    const w0 = Date.now(); await sleep(secs * 1000); const wall = (Date.now() - w0) / 1000, tick = 100;
    const fps = (await p.eval(`globalThis.__rafN`)) / wall;
    const by = {}; for (const x of procs) by[x.type] = (by[x.type] ?? 0) + (cpuOf(x.id) - c0[x.id]) / tick / wall * 100;
    console.log("CPU% of one core: " + Object.entries(by).filter(([k]) => /renderer|GPU|browser/.test(k)).map(([k, v]) => `${k}=${v.toFixed(1)}`).join(" ") + ` | rAF fps(with probe)=${fps.toFixed(1)} | tag=${TAG}`);
    { const a1 = await all(); console.log("breakdown s/10s: " + ["ScriptDuration", "LayoutDuration", "RecalcStyleDuration"].map(k => k.replace("Duration", "") + "=" + ((a1[k] - a0[k]) / secs * 100).toFixed(1) + "%").join(" ")); }
    console.log(`main-thread busy ${(((await task()) - t0) / secs * 100).toFixed(1)}% over ${secs}s (${w}x${h} ${theme}, effects=${effects.join("+") || "none"} ${STRENGTH}, look=${LOOK})`);
  }
  if (MEASURE) console.log("probe2", await p.eval(`JSON.stringify({cur: document.querySelector(".g-cur")?.textContent, tl: document.querySelector(".g-trackline")?.style.transform})`));
  if (MEASURE) console.log("tile draws", await p.eval(`globalThis.__bvDraws`));
  const file = path.join(OUT, `beat-${TAG}-${w}x${h}-${theme}.png`);
  await p.shot(file);
  console.log(await p.eval(`JSON.stringify({ bv: Boolean(document.querySelector(".bv")), grid: Boolean(document.querySelector(".bgs")), revealed: Boolean(document.querySelector(".bgs.revealed")), shell: document.querySelector(".app-shell")?.className.includes("np-gridbar"), tiles: document.querySelectorAll(".trackline canvas").length, segs: document.querySelectorAll(".bv-dot-beat").length })`), file);
  if (p.errors().length) console.log("page errors", p.errors().slice(0, 3));
  await p.close();
}
process.exit(process.exitCode ?? 0);
