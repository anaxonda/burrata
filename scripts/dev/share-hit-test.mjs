#!/usr/bin/env node
// Hit test for the sharing / Party marker: its touch area must stay around the marker in every placement, so it can
// never swallow a tap meant for Play, Next, the heart, the artist links or More (needs real layout: jsdom has none).
//   npx vite --configLoader runner --port 14203 --host 127.0.0.1
//   node scripts/dev/share-hit-test.mjs --url http://127.0.0.1:14203 [--out DIR] [--only radio]
// Uses the ui-shots stub bridge (no daemon, no audio, no user data). Exits 1 when a check fails.
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";

const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const URL_BASE = arg("url", "http://127.0.0.1:14203");
const OUT = arg("out", "");
const ONLY = arg("only", "");
const sleep = ms => new Promise(r => setTimeout(r, ms));
if (OUT) fs.mkdirSync(OUT, { recursive: true });

/** How far outside its drawn box the marker may still take a tap (CSS px). */
const REACH = 24;
const VIEWPORTS = [
  { width: 360, height: 760, mobile: true },
  { width: 390, height: 844, mobile: true },
  { width: 844, height: 390, mobile: true },
  { width: 1365, height: 800, mobile: false },
];

const playing = (radio, mode) => `(() => {
  localStorage.setItem("burrata.np-hide-controls.v1", "0"); // measure with every control on screen
  const inv = window.__TAURI__.core.invoke;
  const track = ${radio}
    ? { id: "rp1", provider: "radioparadise", providerId: "rp1", sourceUrl: "http://example.invalid/s", artist: "The Cure", title: "Pictures of You", album: "Disintegration", durationSeconds: null, favorite: false, provenance: {}, artworkUrl: null }
    : { id: "np1", provider: "local", providerId: "np1", sourceUrl: "", artist: "Daft Punk", title: "Instant Crush", album: "Random Access Memories", trackNumber: 5, durationSeconds: 337, favorite: true, provenance: {}, localAvailability: "available", localPath: "/music/np1.flac", artworkUrl: null };
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: track.id, entryId: "e1", track, candidate: null, queue: [track], queueRevision: 1, queueOffset: 0, queueTotal: 1, queueEntryIds: ["e1"], currentIndex: 0, paused: false, position: 85, duration: ${radio} ? 0 : 337, volume: 0.8, canSeek: !${radio}, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  const share = { running: true, enabled: true, connected: 1, clients: [], party: ${mode === "party"} };
  const party = { active: true, connected: 1, recentAdds: [] };
  window.__TAURI__.core.invoke = async (cmd, a) => {
    const name = cmd === "call_shared_tool" ? a?.name : cmd;
    if (name === "get_network_share") return share;
    if (name === "get_party") return party;
    if (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(name)) return null;
    if (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(name)) return snap;
    return inv(cmd, a);
  };
})();`;

const MEASURE = `(() => {
  const marks = [...document.querySelectorAll(".share-indicator-button")].filter(e => e.getClientRects().length);
  if (!marks.length) return { marks: 0 };
  const mark = marks[0], r = mark.getBoundingClientRect();
  const isMark = e => Boolean(e && e.closest(".share-indicator-button"));
  // Every point of the window that the marker takes, as the farthest distance from its drawn box.
  let reach = 0, own = 0;
  for (let y = 1; y < innerHeight; y += 3) for (let x = 1; x < innerWidth; x += 3) {
    if (!isMark(document.elementFromPoint(x, y))) continue;
    own++;
    reach = Math.max(reach, r.left - x, x - r.right, r.top - y, y - r.bottom);
  }
  const blocked = [], checked = [];
  for (const el of document.querySelectorAll("footer.player button, footer.player a[href], .phone-player-tabs button, .phone-np-handle button")) {
    if (el === mark || !el.getClientRects().length || el.disabled || el.closest("[inert]")) continue;
    const b = el.getBoundingClientRect(), x = b.x + b.width / 2, y = b.y + b.height / 2;
    if (b.width < 2 || x < 0 || y < 0 || x > innerWidth || y > innerHeight) continue;
    const name = (el.getAttribute("aria-label") || el.textContent || el.className).trim().slice(0, 30);
    checked.push(name);
    if (isMark(document.elementFromPoint(x, y))) blocked.push(name);
  }
  return { marks: marks.length, own, reach: Math.round(reach), blocked, checked, box: [r.x, r.y, r.width, r.height].map(Math.round), place: mark.dataset.place || "" };
})()`;

// "bar" is the mini / desktop bar; "np" is the full Now Playing screen.
let failed = false;
for (const vp of VIEWPORTS) {
  for (const radio of [false, true]) {
    for (const mode of ["sharing", "party"]) {
      for (const surface of ["bar", "np"]) {
        const name = `${vp.width}x${vp.height}-${radio ? "radio" : "track"}-${mode}-${surface}`;
        if (ONLY && !name.includes(ONLY)) continue;
        for (const theme of ["dark", "light"]) {
          if (theme === "light" && !OUT) continue;
          const p = await session(vp, theme);
          // A stalled page must fail its case, not hang the run.
          const stall = setTimeout(() => { console.log("FAIL", name, theme, "timed out"); process.exit(1); }, 180_000);
          try {
            await p.s("Page.addScriptToEvaluateOnNewDocument", { source: playing(radio, mode) });
            await p.goto(URL_BASE + "/");
            for (let i = 0; i < 160 && !(await p.eval(`Boolean(document.querySelector(".share-indicator-button")?.getClientRects().length)`)); i++) await sleep(250);
            let opened = true;
            if (surface === "np") {
              const isOpen = () => p.eval(`Boolean(document.querySelector(".app-shell.phone-np"))`);
              for (let i = 0; i < 40; i++) {
                if (vp.mobile && await isOpen()) break;
                if (i % 8 === 0) await p.eval(`(document.querySelector("footer.player .now-playing-open") || document.querySelector("footer.player .mini-art"))?.click()`);
                await sleep(500);
                if (!vp.mobile && i >= 3) break;
              }
              if (vp.mobile) opened = await isOpen();
              await sleep(1000); // let the opening transition settle
            }
            const m = await p.eval(MEASURE);
            const bad = opened ? [] : ["Now Playing did not open"];
            if (!m?.marks) bad.push("no marker shown");
            else {
              if (!m.own) bad.push("marker cannot be tapped");
              if (m.reach > REACH) bad.push(`marker takes taps ${m.reach}px outside itself`);
              if (m.blocked.length) bad.push(`blocks: ${m.blocked.join(", ")}`);
              if (!m.checked.length) bad.push("no controls found");
            }
            if (bad.length) failed = true;
            console.log(bad.length ? "FAIL" : "PASS", name, theme, bad.join("; "), m?.marks ? `controls=${m.checked.length} box=${m.box} ${m.place}` : "");
            if (OUT) await p.shot(path.join(OUT, `${name}-${theme}.png`));
          } finally { clearTimeout(stall); await p.close(); }
        }
      }
    }
  }
}
process.exit(failed ? 1 : 0);
