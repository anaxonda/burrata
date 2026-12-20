#!/usr/bin/env node
// Now Playing artwork fallbacks: generated cover (no artwork) and station logos on a backdrop, square and record, dark+light.
//   node scripts/dev/np-art-fallback-shots.mjs --url http://127.0.0.1:14231 --out DIR [--sizes 1640x900,390x844] [--themes dark,light]
//        [--cases gen-a,gen-long,logo-rp,...] [--logos DIR_WITH_PNGS]
// Stub bridge only (ui-shots.mjs): no user data. Logos are public station logos fetched by the provider probe, or synthetic.
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out", "art-fallback-shots"));
const URL_BASE = arg("url", "http://127.0.0.1:14231");
const LOGOS = path.resolve(arg("logos", "logos"));
const sizes = arg("sizes", "1640x900,390x844").split(",").map(s => s.split("x").map(Number));
const themes = arg("themes", "dark,light").split(",");
const styles = arg("styles", "square,record").split(",");
fs.mkdirSync(OUT, { recursive: true });
const sleep = ms => new Promise(r => setTimeout(r, ms));
const file = (name) => { const f = path.join(LOGOS, name); return fs.existsSync(f) ? "data:image/png;base64," + fs.readFileSync(f).toString("base64") : null; };
const svgUrl = (w, h, inner) => "data:image/svg+xml;utf8," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">${inner}</svg>`);
const synthetic = {
  "lowres-white": svgUrl(192, 192, `<rect width="192" height="192" fill="#fff"/><circle cx="96" cy="96" r="60" fill="#c8202f"/><text x="96" y="110" font-size="40" font-weight="700" text-anchor="middle" fill="#fff" font-family="Arial">FM</text>`),
  "white-on-transparent": svgUrl(540, 540, `<g fill="#fff"><circle cx="270" cy="270" r="190" fill="none" stroke="#fff" stroke-width="28"/><text x="270" y="305" font-size="110" font-weight="700" text-anchor="middle" font-family="Arial">NOVA</text></g>`),
  "wordmark": svgUrl(1542, 622, `<text x="771" y="400" font-size="260" font-weight="800" text-anchor="middle" fill="#7a1fa2" font-family="Arial">THE NORTH</text>`),
};
// case -> { track fields } | { logo }
const CASES = {
  "gen-a": { artist: "Aurora Vale", title: "Glass Harbour", album: "Night Drive" },
  "gen-b": { artist: "Hollow Pines", title: "Paper Moons", album: "Static Garden" },
  "gen-long": { artist: "The Extraordinarily Long-Named Philharmonic Chamber Orchestra of Somewhere", title: "Instant Crush (feat. Julian Casablancas) - Extended Anniversary Mix", album: "RAM" },
  "gen-cjk": { artist: "久石譲", title: "天空の城ラピュタ 君をのせて", album: "" },
  "logo-rp": { logo: file("Radio_Paradise.png"), station: "Radio Paradise" },
  "logo-franceinter": { logo: file("France_Inter.png"), station: "France Inter" },
  "logo-mpr": { logo: file("MPR.png") ?? file("MPR_News.png"), station: "MPR" },
  "logo-north": { logo: file("The_North_103.3.png"), station: "The North 103.3" },
  "logo-mansion": { logo: file("MansionNET.png"), station: "MansionNET" },
  "logo-nova": { logo: file("Nova.png") ?? file("Radio_Nova.png"), station: "Nova" },
  "logo-lowres-white": { logo: synthetic["lowres-white"], station: "Low-res FM" },
  "logo-white-transparent": { logo: synthetic["white-on-transparent"], station: "Nova White" },
  "logo-wordmark": { logo: synthetic["wordmark"], station: "The North" },
  "radio-nologo": { logo: null, station: "Mansion Radio" },
};
const only = arg("cases", "").split(",").filter(Boolean);
const playing = (c, name, style) => `(() => {
  const inv = window.__TAURI__.core.invoke;
  const c = ${JSON.stringify(c)};
  const radio = ${JSON.stringify(Boolean(c.station))};
  const base = { id: "np1", provider: radio ? "radio" : "local", providerId: radio ? "st1" : "np1", sourceUrl: "", favorite: false, durationSeconds: radio ? 0 : 337, localAvailability: "available", localPath: "/music/np1.flac" };
  const track = radio ? { ...base, id: "radio:st1", artist: "Internet radio", title: c.station, provenance: { stationId: "st1", radioStationId: "st1", radioStationName: c.station, sourceKind: "radio", radioStreamUrl: "https://stream.example.test/live" } }
    : { ...base, artist: c.artist, title: c.title, album: c.album, trackNumber: 5 };
  const stations = [{ id: "st1", name: c.station || "x", provider: "custom", streamUrl: "https://stream.example.test/live", faviconUrl: null, homepageUrl: "https://example.test/", sourceUrl: "https://example.test/", country: "", tags: "" }];
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: track.id, entryId: "e1", track, candidate: null, queue: [track], queueRevision: 1, queueOffset: 0, queueTotal: 1, queueEntryIds: ["e1"], currentIndex: 0, paused: false, position: 42, duration: track.durationSeconds, volume: 0.8, canSeek: !radio, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  window.__TAURI__.core.invoke = async (cmd, a) => (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(cmd)) ? null
    : cmd === "get_radio_stations" ? stations
    : cmd === "resolve_radio_station_artwork_large" ? (c.logo ?? null)
    : cmd === "resolve_radio_station_artwork" ? null
    : (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(cmd) || ["get_playback_snapshot", "migrate_native_playback"].includes(a?.name)) ? snap : inv(cmd, a);
})();`;
for (const [name, c] of Object.entries(CASES)) {
  if (only.length && !only.includes(name)) continue;
  if (name.startsWith("logo") && !c.logo) { console.log("skip", name, "(no logo file)"); continue; }
  for (const style of styles) for (const theme of themes) for (const [w, h] of sizes) {
    const p = await session({ name: `${w}x${h}`, width: w, height: h, mobile: w < 700 }, theme);
    await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `localStorage.setItem("burrata.np-artwork-style.v1", "${style}"); localStorage.setItem("burrata.np-bg-movement.v1", "still");` + playing(c, name, style) });
    await p.goto(URL_BASE + "/");
    const desktop = w > 700;
    for (let i = 0; i < 12; i++) {
      await p.eval(desktop ? `document.querySelector('footer.player button[aria-label="Full-screen Now Playing"]:not(:disabled)')?.click() ?? false` : `document.querySelector("footer.player .now-playing-open:not(:disabled)")?.click()`);
      await sleep(600);
      if (await p.eval(`Boolean(document.querySelector(".now-playing-view"))`)) break;
    }
    await sleep(2500);
    if (!(await p.eval(`Boolean(document.querySelector(".now-playing-view"))`))) { console.error(`FAIL: Now Playing did not open ${name} ${w}x${h} ${theme}`); process.exitCode = 1; await p.close(); continue; }
    const out = path.join(OUT, `${name}-${style}-${w}x${h}-${theme}.png`);
    await p.shot(out);
    console.log(out, await p.eval(`JSON.stringify({ gen: Boolean(document.querySelector(".hero-art img.generated-cover")), logo: Boolean(document.querySelector(".hero-art .logo-image")), bg: document.querySelector(".hero-art .image-frame")?.style.background })`));
    if (p.errors().length) console.log("page errors", p.errors().slice(0, 3));
    await p.close();
  }
}
process.exit(process.exitCode ?? 0);
