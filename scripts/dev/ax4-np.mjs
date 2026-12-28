// UNCOMMITTED audit harness for Now Playing. node ax4-np.mjs --port 19450 --url ... --out DIR --set A|B|C|D|E
import fs from "node:fs";
import path from "node:path";
import { session } from "./ui-shots.mjs";
const arg = (n, f) => { const i = process.argv.indexOf(`--${n}`); return i > 0 ? process.argv[i + 1] : f; };
const OUT = path.resolve(arg("out")), URL_BASE = arg("url"), SET = arg("set", "A");
const sleep = ms => new Promise(r => setTimeout(r, ms));
fs.mkdirSync(OUT, { recursive: true });
const svg = s => "data:image/svg+xml," + encodeURIComponent(s);
const COVERS = {
  dark: svg('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" viewBox="0 0 400 400"><rect width="400" height="400" fill="#07080c"/><circle cx="200" cy="200" r="110" fill="none" stroke="#1b2233" stroke-width="10"/><text x="200" y="212" font-size="34" text-anchor="middle" fill="#2a3350" font-family="sans-serif">DARK</text></svg>'),
  white: svg('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" viewBox="0 0 400 400"><rect width="400" height="400" fill="#fbfbfb"/><circle cx="200" cy="200" r="110" fill="none" stroke="#e4e4e4" stroke-width="10"/><text x="200" y="212" font-size="34" text-anchor="middle" fill="#d6d6d6" font-family="sans-serif">WHITE</text></svg>'),
  colour: svg('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" viewBox="0 0 400 400"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#ff2d75"/><stop offset=".5" stop-color="#ffd400"/><stop offset="1" stop-color="#00c2ff"/></linearGradient></defs><rect width="400" height="400" fill="url(#g)"/><circle cx="130" cy="140" r="70" fill="#7a1fff"/><circle cx="280" cy="270" r="80" fill="#00e08a"/></svg>'),
  yellow: svg('<svg xmlns="http://www.w3.org/2000/svg" width="400" height="400" viewBox="0 0 400 400"><rect width="400" height="400" fill="#f2d21b"/><circle cx="200" cy="200" r="110" fill="none" stroke="#d9b800" stroke-width="10"/></svg>'),
  logo: svg('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64"><rect width="64" height="64" fill="#fff"/><circle cx="32" cy="32" r="20" fill="#d6283a"/><text x="32" y="38" font-size="16" text-anchor="middle" fill="#fff" font-family="sans-serif">FM</text></svg>'),
};
const playing = (cover, kind, grid) => `(() => {
  const ART = ${cover ? JSON.stringify(COVERS[cover]) : "null"};
  const inv = window.__TAURI__.core.invoke;
  const radio = ${JSON.stringify(kind)};
  const bpmAnalysis = ${grid ? "{ source: 'test', status: 'complete', bpm: 120, confidence: 0.9, beatGrid: { version: 1, firstBeatMs: 200, beatsPerBar: 4, downbeatOffsetMs: 0, downbeatConfidence: 0.8, beatCount: 600, sections: [{ startMs: 200, bpm: 120 }] } }" : "null"};
  const mk = (i, t, a, al) => ({ id: "q" + i, provider: "local", providerId: "q" + i, sourceUrl: "", artist: a, title: t, album: al, trackNumber: i + 1, durationSeconds: 200 + i * 11, favorite: i === 0, provenance: bpmAnalysis ? { bpmAnalysis } : {}, localAvailability: "available", localPath: "/music/q" + i + ".flac", artworkUrl: ART, bpm: 120 });
  const queue = [mk(0, "Instant Crush (feat. Julian Casablancas) - Extended Anniversary Mix", "Daft Punk", "Random Access Memories (Deluxe Edition)"), mk(1, "Night Drive", "Aurora Vale", "Glass Harbour"), mk(2, "Glass Harbour", "Aurora Vale", "Glass Harbour"), mk(3, "Paper Moons", "Hollow Pines", "Static Garden"), mk(4, "Slow Bloom", "Copper Lane", "Low Tide")];
  if (radio) { Object.assign(queue[0], { provider: "internet-radio", providerId: "st1", localAvailability: "unavailable", localPath: null, artworkUrl: ART, album: "Radio Paradise", title: radio === "ident" ? "Windowlicker" : "Radio Paradise \\u00B7 Mellow Mix", artist: radio === "ident" ? "Aphex Twin" : "Radio Paradise", provenance: { sourceKind: "radio", radioStationName: "Radio Paradise \\u00B7 Mellow Mix", radioStationId: "st1" }, durationSeconds: 0 }); }
  const snap = { engine: "native", revision: 5, generation: 1, status: "playing", trackId: "q0", entryId: "e0", track: queue[0], candidate: null, queue, queueRevision: 1, queueOffset: 0, queueTotal: 5, queueEntryIds: queue.map((_, i) => "e" + i), currentIndex: 0, paused: false, position: radio ? 0 : 85, duration: radio ? 0 : 337, volume: 0.8, canSeek: !radio, canVolume: true, shuffle: false, repeat: "off", playerMessage: "", quality: {} };
  const hist = queue.map((t, i) => ({ sessionId: "s" + i, id: "h" + i, track: t, playedAt: "2026-12-1" + i + "T10:00:00Z", position: 100, durationSeconds: t.durationSeconds, source: "local" }));
  window.__TAURI__.core.invoke = async (cmd, a) => { const n = cmd === "call_shared_tool" ? a.name : cmd;
    if (["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(n)) return null;
    if (["get_playback_snapshot", "playback_state", "migrate_native_playback"].includes(n)) return snap;
    if (["list_playback_history", "search_playback_history"].includes(n)) return { items: hist, entries: hist, total: hist.length };
    return inv(cmd, a); };
})();`;
const OPEN = "(document.querySelector('footer.player button[aria-label=\"Full-screen Now Playing\"]:not(:disabled)')||((innerWidth<700||innerHeight<500)&&document.querySelector('footer.player .now-playing-open')))?.click()";
const FSBTN = `!!document.querySelector('footer.player button[aria-label="Full-screen Now Playing"]')`;
const K = {
  bg: "burrata.np-background.v1", style: "burrata.np-artwork-style.v1", spin: "burrata.np-spin-speed.v1", mult: "burrata.np-spin-multiplier.v1", move: "burrata.np-bg-movement.v1",
  tint: "burrata.np-cover-tint.v1", pulse: "burrata.np-beat-pulse.v1", ring: "burrata.np-beat-ring.v1", grid: "burrata.np-beat-gridbar.v1", place: "burrata.np-grid-placement.v1",
  vert: "burrata.np-grid-vertical.v1", zoom: "burrata.np-beat-zoom.v1", slim: "burrata.np-slim-seek.v1", hide: "burrata.np-hide-controls.v1", side: "burrata.np-side-lyrics.v1", label: "burrata.np-record-label.v1",
};
const VPS = { d1440: [1440, 900], d1280: [1280, 720], n900: [900, 700], t768: [768, 1024], p390: [390, 844], l844: [844, 390], l760: [760, 360] };
const vp0 = o => o.vp + (o.theme ?? 'dark');
export async function shoot(name, o) {
  if (process.env.VPF && !process.env.VPF.split(',').includes(o.vp)) return; const [w, h] = VPS[o.vp]; const theme = o.theme ?? "dark";
  const p = await session({ name: o.vp, width: w, height: h, mobile: w < 700 || h < 500 }, theme);
  const file = path.join(OUT, `${name}${o.fileTag ? "-" + o.fileTag : ""}-${o.vp}-${theme}.png`);
  try {
    const init = Object.entries(o.ls ?? {}).map(([k, v]) => `localStorage.setItem(${JSON.stringify(K[k] ?? k)}, ${JSON.stringify(String(v))});`).join("") + (o.reduce ? "" : "");
    await p.s("Page.addScriptToEvaluateOnNewDocument", { source: `(() => { const inv = window.__TAURI__.core.invoke; window.__TAURI__.core.invoke = async (c, a) => ["get_backup_frontend_preferences", "get_backup_playback_restore"].includes(c === "call_shared_tool" ? a.name : c) ? null : inv(c, a); })()` });
    if (o.playing !== false) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: playing(o.cover === undefined ? "colour" : o.cover, o.radio, o.grid) });
    if (o.init || init) await p.s("Page.addScriptToEvaluateOnNewDocument", { source: init + (o.init ?? "") });
    if (o.reduce) await p.s("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: theme }, { name: "prefers-reduced-motion", value: "reduce" }] });
    await p.goto(URL_BASE + (o.url ?? "/") + (o.url && theme === "light" ? "?light=1" : ""));
    if (o.open !== false) { let ok = false; for (let t = 0; t < 8 && !ok; t++) { await sleep(900); await p.eval(OPEN); await sleep(w < 700 || h < 500 ? 2200 : 1300); for (let q = 0; q < 6 && !ok; q++) { ok = await p.eval("!!document.querySelector('.now-playing-view')"); if (!ok) await sleep(500); } if (!ok && t >= 2 && w >= 700 && h >= 500 && !(await p.eval(FSBTN))) { await p.eval("document.querySelector('.player-overflow-trigger')?.click()"); await sleep(500); await p.eval("(()=>{const b=[...document.querySelectorAll('[role=menuitem],button,li')].find(e=>/Full-screen Now Playing/.test((e.textContent||'')+(e.getAttribute('aria-label')||''))&&e.getBoundingClientRect().width>0&&!e.matches('footer.player > * button.icon-button'));b?.click();return !!b})()"); await sleep(1200); } ok = await p.eval("!!document.querySelector('.now-playing-view')"); } if (!ok) console.log("NOFS", name, o.vp, theme); }
    for (const st of o.steps ?? []) { const v = await p.eval(st.eval ?? st); if (st.save) fs.writeFileSync(path.join(OUT, '..', 'ct-json-' + st.save), typeof v === 'string' ? v : JSON.stringify(v)); if (st.print) console.log("  EVAL", name, o.tag ?? "", vp0(o), JSON.stringify(v)); await sleep(st.wait ?? 700); }
    const frames = o.frames ?? 1;
    for (let i = 0; i < frames; i++) { await p.shot(frames > 1 ? file.replace(".png", `-f${i}.png`) : file); if (i < frames - 1) await sleep(300); }
    const diag = await p.eval(`(() => { const r = []; if (document.querySelector('.phone-sheet, [role=menu], .player-overflow-menu, .np-display-menu')) r.push('MENUOPEN'); const root = document.querySelector('.now-playing-view, .kiosk, .party-screen') || document.body;
      const cov = document.querySelector('.now-playing-view img.cover, .np-art img, .np-cover img, .now-playing-view [class*=art] img');
      if (cov) { const b = cov.getBoundingClientRect(); r.push('cover@' + [b.left, b.top, b.width, b.height].map(Math.round).join(',') + ' cx=' + Math.round(b.left + b.width / 2) + '/' + Math.round(innerWidth / 2)); } else r.push('nocover');
      const ov = []; for (const e of document.querySelectorAll('body *')) { const b = e.getBoundingClientRect(); if (b.width && (b.right > innerWidth + 1 || b.left < -1) && getComputedStyle(e).position !== 'fixed' && !e.closest('[aria-hidden=true],.sr-only')) { ov.push((e.className?.baseVal ?? e.className ?? '').toString().slice(0, 30) + '@' + Math.round(b.left) + '-' + Math.round(b.right)); if (ov.length > 3) break; } }
      if (ov.length) r.push('OVERFLOW ' + ov.join('|')); return r.join(' '); })()`);
    console.log(path.basename(file), diag, p.errors().slice(0, 3).map(e => JSON.stringify(e).slice(0, 300)).join(" "));
    if (o.perf) {
      await p.s("Performance.enable"); const get = async () => Object.fromEntries((await p.s("Performance.getMetrics")).metrics.map(m => [m.name, m.value]));
      const a = await get(); await sleep(3000); const b = await get();
      const td = b.TaskDuration - a.TaskDuration, wall = b.Timestamp - a.Timestamp, sd = b.ScriptDuration - a.ScriptDuration, ld = (b.LayoutDuration - a.LayoutDuration) + (b.RecalcStyleDuration - a.RecalcStyleDuration);
      console.log("PERF", name, o.vp, theme, JSON.stringify({ taskPct: +(td / wall * 100).toFixed(1), scriptPct: +(sd / wall * 100).toFixed(1), layoutStylePct: +(ld / wall * 100).toFixed(1) }));
    }
    return p;
  } catch (e) { console.log("FAIL", name, o.vp, theme, e.message.slice(0, 150)); }
  finally { await p.close(); }
}
const sets = {};
const ALLVP = Object.keys(VPS);
// A: covers x all viewports x themes (default artwork view)
sets.A = async () => { for (const theme of ["dark", "light"]) for (const vp of ALLVP) { if (theme === "light" && !["d1440","p390","l844","t768","n900"].includes(vp)) continue;
  for (const cover of ["dark", "white", "colour"]) await shoot(`cover-${cover}`, { vp, theme, cover });
  await shoot("cover-none", { vp, theme, cover: null });
  await shoot("radio-logo", { vp, theme, cover: "logo", radio: "station" });
  await shoot("radio-ident", { vp, theme, cover: "logo", radio: "ident" });
} };
const SC3 = [["d1440", "dark"], ["d1440", "light"], ["p390", "dark"], ["p390", "light"], ["l844", "dark"], ["l844", "light"]];
sets.B = async () => { for (const [vp, theme] of SC3) for (const cover of (vp === "l844" ? ["colour"] : ["colour", "white"])) {
  const c = { vp, theme, cover, grid: true };
  await shoot(`record-spin-${cover}`, { ...c, ls: { style: "record", spin: "record" }, frames: 3 });
  await shoot(`record-still-${cover}`, { ...c, ls: { style: "record", spin: "still" } });
  await shoot(`record-x2-${cover}`, { ...c, ls: { style: "record", spin: "record", mult: 2 } });
  await shoot(`record-label-${cover}`, { ...c, ls: { style: "record", label: "cover" } });
  await shoot(`bg-black-${cover}`, { ...c, ls: { bg: "black" } });
  await shoot(`bg-still-${cover}`, { ...c, ls: { move: "still" } });
  await shoot(`bg-lively-${cover}`, { ...c, ls: { move: "lively" }, frames: 3 });
  await shoot(`tint-fullscreen-${cover}`, { ...c, ls: { tint: "fullscreen" } });
  await shoot(`tint-everywhere-${cover}`, { ...c, ls: { tint: "everywhere" }, steps: ["document.querySelector('footer.player .queue-toggle')?.click()"] });
  await shoot(`tint-off-${cover}`, { ...c, ls: { tint: "off" } });
  await shoot(`tint-everywhere-lib-${cover}`, { ...c, ls: { tint: "everywhere" }, open: false });
} };
sets.C = async () => { for (const [vp, theme] of SC3) { const c = { vp, theme, cover: "colour", grid: true };
  await shoot("grid-bar", { ...c, ls: { grid: 1, place: "bar" }, frames: 2 });
  await shoot("grid-across", { ...c, ls: { grid: 1, place: "across" }, frames: 3 });
  for (const v of ["top", "centre", "bottom"]) await shoot(`grid-full-${v}`, { ...c, ls: { grid: 1, place: "full", vert: v } });
  await shoot("grid-whole", { ...c, ls: { grid: 1, place: "bar", zoom: "whole" } });
  await shoot("grid-whole-across", { ...c, ls: { grid: 1, place: "across", zoom: "whole" } });
  await shoot("grid-scrolled", { ...c, ls: { grid: 1 }, steps: [{ eval: "(()=>{const v=document.querySelector('.now-playing-view');v.scrollTop=Math.max(300,v.clientHeight*0.8);return v.scrollTop})()", wait: 1000, print: true }] });
  await shoot("pulse-subtle", { ...c, ls: { pulse: "subtle" }, frames: 3 });
  await shoot("pulse-strong", { ...c, ls: { pulse: "strong" }, frames: 3 });
  await shoot("ring-subtle", { ...c, ls: { ring: "subtle" }, frames: 3 });
  await shoot("ring-strong", { ...c, ls: { ring: "strong" }, frames: 3 });
  await shoot("slim-seek", { ...c, ls: { slim: 1 } });
  await shoot("hide-idle", { ...c, ls: { hide: 1 }, steps: [{ eval: "1", wait: 5500 }] });
  await shoot("hide-hover", { ...c, ls: { hide: 1 }, steps: [{ eval: "1", wait: 5500 }, { eval: "document.dispatchEvent(new MouseEvent('mousemove',{clientX:200,clientY:200,bubbles:true}));window.dispatchEvent(new Event('pointermove'));1", wait: 600 }] });
  await shoot("hide-off", { ...c, ls: { hide: 0 }, steps: [{ eval: "1", wait: 5500 }] });
  await shoot("reduce-motion", { ...c, ls: { style: "record", move: "lively", pulse: "strong", ring: "strong" }, reduce: true });
} };
const panelSteps = (sel, label) => [`(()=>{const b=[...document.querySelectorAll('button,[role=tab]')].find(e=>/${label}/i.test((e.getAttribute('aria-label')||'')+' '+e.textContent)&&e.getBoundingClientRect().width>0);if(b){b.click();return 'clicked '+(b.getAttribute('aria-label')||b.textContent).trim().slice(0,20)}return 'none'})()`];
sets.D = async () => { for (const [vp, theme] of SC3) for (const cover of ["colour", "white"]) { const c = { vp, theme, cover, grid: true };
  await shoot(`panel-lyrics-${cover}`, { ...c, steps: [{ ...{ eval: panelSteps(0, "lyrics")[0] }, print: true, wait: 1200 }] });
  await shoot(`panel-queue-${cover}`, { ...c, ls: { tint: "everywhere" }, steps: [{ eval: "document.querySelector('footer.player .queue-toggle, button[aria-label*=\"ueue\"]')?.click()", wait: 1200 }] });
  await shoot(`panel-info-${cover}`, { ...c, steps: [{ eval: panelSteps(0, "info|details")[0], print: true, wait: 1200 }] });
  await shoot(`side-lyrics-${cover}`, { ...c, ls: { side: 1 }, steps: [{ eval: panelSteps(0, "lyrics")[0], print: true, wait: 1200 }] });
  await shoot(`display-menu-${cover}`, { ...c, steps: [{ eval: "document.querySelector('button.display-button[aria-label=\"Display\"]')?.click()", wait: 900 }] });
  await shoot(`timing-sheet-${cover}`, { ...c, steps: [{ eval: "document.querySelector('button.display-button[aria-label=\"Display\"]')?.click()", wait: 900 }, { eval: "(()=>{const b=[...document.querySelectorAll('button')].find(e=>/timing/i.test(e.textContent)&&e.getBoundingClientRect().width>0);b?.click();return !!b})()", print: true, wait: 900 }] });
} };
sets.E = async () => { for (const [vp, theme] of SC3) {
  await shoot("playbar-lib", { vp, theme, open: false, grid: true });
  await shoot("playbar-lib-tint", { vp, theme, open: false, grid: true, ls: { tint: "everywhere" } });
  await shoot("playbar-radio", { vp, theme, open: false, cover: "logo", radio: "ident" });
  await shoot("select-mode", { vp, theme, open: false, url: "/", steps: [{ eval: "location.hash='';(()=>{const b=[...document.querySelectorAll('button')].find(e=>/select/i.test((e.getAttribute('aria-label')||'')+e.textContent)&&e.getBoundingClientRect().width>0);b?.click();return !!b})()", print: true, wait: 900 }] });
} };

const OVF = ".player-overflow-trigger";
sets.F = async () => { for (const [vp, theme] of SC3) { const c = { vp, theme, cover: "colour", grid: true };
  await shoot("timing-sheet", { ...c, steps: [{ eval: `(()=>{const b=document.querySelector('${OVF}');b?.click();return !!b})()`, print: true, wait: 800 }, { eval: "(()=>{const b=[...document.querySelectorAll('button,[role=menuitem],li')].find(e=>/Timing/.test(e.textContent)&&e.getBoundingClientRect().width>0);b?.click();return !!b})()", print: true, wait: 900 }] });
  await shoot("overflow-menu", { ...c, steps: [{ eval: `document.querySelector('${OVF}')?.click()`, wait: 800 }] });
  await shoot("side-lyrics-on", { ...c, ls: { side: 1 } });
  await shoot("side-lyrics-on-white", { ...c, cover: "white", ls: { side: 1 } });
} for (const theme of ["dark","light"]) for (const vp of ["d1280","n900","t768","l760"]) { const c = { vp, theme, cover: "colour", grid: true };
  await shoot("side-lyrics-on", { ...c, ls: { side: 1 } });
  await shoot("display-menu", { ...c, steps: [{ eval: "document.querySelector('button.display-button[aria-label=\"Display\"]')?.click()", wait: 900 }] });
  await shoot("record", { ...c, ls: { style: "record" } });
  await shoot("grid-across", { ...c, ls: { grid: 1, place: "across" } });
} };
sets.G = async () => { for (const [vp, theme] of SC3) { const c = { vp, theme, cover: "colour", grid: true };
  for (const [nm, ls] of [["pulse-subtle", { pulse: "subtle" }], ["pulse-strong", { pulse: "strong" }], ["ring-subtle", { ring: "subtle" }], ["ring-strong", { ring: "strong" }], ["grid-bar", { grid: 1 }], ["record", { style: "record" }], ["ambient-lively", { move: "lively" }], ["baseline", {}], ["everything", { style: "record", pulse: "strong", ring: "strong", grid: 1, place: "across", move: "lively" }]]) await shoot("perf-" + nm, { ...c, ls, perf: true });
} };

const CONTRAST = `(() => { const parse = c => { const m = c.match(/[\\d.]+/g)?.map(Number) || [0,0,0,0]; return { r: m[0], g: m[1], b: m[2], a: m[3] ?? 1 }; };
  const lum = ({r,g,b}) => { const f = v => { v /= 255; return v <= .03928 ? v / 12.92 : ((v + .055) / 1.055) ** 2.4; }; return .2126 * f(r) + .7152 * f(g) + .0722 * f(b); };
  const comp = (top, under) => ({ r: top.r * top.a + under.r * (1 - top.a), g: top.g * top.a + under.g * (1 - top.a), b: top.b * top.a + under.b * (1 - top.a), a: 1 });
  const bgOf = el => { const stack = []; for (let e = el; e; e = e.parentElement) { const cs = getComputedStyle(e); if (cs.backgroundImage !== 'none') return null; const c = parse(cs.backgroundColor); if (c.a > 0) { stack.push(c); if (c.a >= 1) break; } } let base = { r: 0, g: 0, b: 0, a: 1 }; for (let i = stack.length - 1; i >= 0; i--) base = comp(stack[i], base); return base; };
  const out = []; const seen = new Set();
  for (const el of document.querySelectorAll('.now-playing-view *, footer.player *, .phone-sheet *, .np-display-menu *')) {
    if (!el.childNodes.length || ![...el.childNodes].some(n => n.nodeType === 3 && n.textContent.trim())) continue;
    const b = el.getBoundingClientRect(); if (!b.width || !b.height || b.bottom < 0 || b.top > innerHeight) continue;
    const cs = getComputedStyle(el); if (cs.visibility === 'hidden' || +cs.opacity === 0) continue;
    const bg = bgOf(el); if (!bg) { out.push('?bgimg ' + (el.textContent.trim().slice(0, 25))); continue; }
    let fg = parse(cs.color); let op = 1; for (let e = el; e; e = e.parentElement) op *= +getComputedStyle(e).opacity; fg = comp({ ...fg, a: fg.a * op }, bg);
    const L1 = lum(fg), L2 = lum(bg), r = (Math.max(L1, L2) + .05) / (Math.min(L1, L2) + .05);
    const size = parseFloat(cs.fontSize); const need = size >= 24 || (size >= 18.66 && +cs.fontWeight >= 700) ? 3 : 4.5;
    const key = el.textContent.trim().slice(0, 25); if (r < need && !seen.has(key)) { seen.add(key); out.push(r.toFixed(2) + ' ' + key + ' ' + size + 'px'); }
  } return out.slice(0, 14).join(' ; '); })()`;
sets.H = async () => { const J = `(() => { const out = []; for (const el of document.querySelectorAll('.now-playing-view *, footer.player *')) { if (![...el.childNodes].some(n => n.nodeType === 3 && n.textContent.trim())) continue; const b = el.getBoundingClientRect(); if (!b.width || !b.height || b.bottom < 0 || b.top > innerHeight || b.height > 120) continue; const cs = getComputedStyle(el); if (cs.visibility === 'hidden') continue; let op = 1; for (let e = el; e; e = e.parentElement) op *= +getComputedStyle(e).opacity; out.push({ t: el.textContent.trim().slice(0, 30), x: b.left, y: b.top, w: b.width, h: b.height, c: cs.color, op, fs: parseFloat(cs.fontSize), fw: +cs.fontWeight }); } return JSON.stringify(out); })()`;
  for (const theme of ["dark", "light"]) for (const vp of ["d1440", "p390"]) for (const cover of ["dark", "white", "colour"]) for (const tint of ["fullscreen", "everywhere"]) {
    const p = await shoot("ct", { fileTag: `${cover}-${tint}`, vp, theme, cover, ls: { tint, hide: 0 }, grid: false, steps: [{ eval: J, wait: 100, save: `ct-${cover}-${tint}-${vp}-${theme}.json` }] }); } };
sets.P = async () => { await shoot("probe", { vp: "d1440", cover: "colour", ls: { move: "still" }, steps: [{ eval: "(()=>{const b=document.querySelector('.np-backdrop');if(!b)return 'nobackdrop';return [b.outerHTML.slice(0,600), [...b.querySelectorAll('*')].map(e=>e.tagName+'.'+e.className+' '+JSON.stringify(getComputedStyle(e).backgroundImage).slice(0,80)+' op='+getComputedStyle(e).opacity).join(' | ')].join(' ## ')})()", print: true, wait: 3000 }] }); };
sets.Q = async () => { await shoot("probeq", { vp: "t768", cover: "colour", open: false, steps: [{ eval: "document.querySelector('footer.player')?.click()", wait: 800 }, { eval: "[...document.querySelectorAll('footer.player button')].map(b=>(b.className+'/'+(b.getAttribute('aria-label')||b.title)).slice(0,60)).join(' | ')+' ## '+[...document.querySelectorAll('.player-overflow-menu *, [role=menu] *')].filter(e=>e.children.length===0).map(e=>e.tagName+':'+e.textContent.trim().slice(0,30)).join(' | ')+' ## trig='+!!document.querySelector('.player-overflow-trigger')", print: true }] }); };
sets.T = async () => { await shoot("t1", { vp: "d1440", cover: "colour", grid: true, ls: { grid: 1 }, perf: true }); await shoot("t2", { vp: "p390", cover: "logo", radio: "ident" }); };

const HOVER = { eval: "document.dispatchEvent(new MouseEvent('mousemove',{clientX:200,clientY:200,bubbles:true}));window.dispatchEvent(new Event('pointermove'));1", wait: 600 };
const DISP = { eval: "document.querySelector('button.display-button[aria-label=\"Display\"]')?.click()", wait: 900 };
const COVERRECT = { eval: "(()=>{const e=document.querySelector('.hero-art');if(!e)return 'none';const b=e.getBoundingClientRect();return [b.left,b.top,b.width,b.height].map(Math.round).join(',')})()", print: true, wait: 50 };
const MENUFIT = { eval: "(()=>{const m=document.querySelector('.np-display-menu, .phone-sheet');if(!m)return 'nomenu';const sc=[m,...m.querySelectorAll('*')].find(e=>e.scrollHeight>e.clientHeight+2&&['auto','scroll'].includes(getComputedStyle(e).overflowY));return 'menu '+Math.round(m.getBoundingClientRect().height)+' scroll='+(sc?sc.scrollHeight+'>'+sc.clientHeight:'no')})()", print: true, wait: 50 };
const OVFTIMING = [{ eval: `document.querySelector('${OVF}')?.click()`, wait: 800 }, { eval: "(()=>{const b=[...document.querySelectorAll('button,[role=menuitem],li')].find(e=>/Timing/.test(e.textContent)&&e.getBoundingClientRect().width>0);b?.click();return !!b})()", wait: 900 }];
sets.R = async () => { const only = (process.env.ROWS || "").split(",").filter(Boolean); const run = async (row, name, o) => { if (only.length && !only.includes(row)) return; await shoot(`${row}-${name}`, o); };
  const g = { grid: true };
  await run("r01", "hide-idle", { vp: "p390", cover: "colour", ls: { hide: 1 }, steps: [{ eval: "1", wait: 5500 }, COVERRECT] });
  await run("r02", "idle-fade", { vp: "p390", cover: "colour", ls: { hide: 1, style: "record" }, steps: [HOVER, { eval: "1", wait: 3150 }] });
  await run("r02", "idle-fade-sq", { vp: "p390", cover: "colour", ls: { hide: 1 }, steps: [HOVER, { eval: "1", wait: 3150 }] });
  await run("r03", "ct-dark-fs", { vp: "p390", theme: "light", cover: "dark", ls: { tint: "fullscreen" } });
  await run("r03", "ct-dark-ev", { vp: "d1440", theme: "light", cover: "dark", ls: { tint: "everywhere" } });
  await run("r04", "idle-d", { vp: "d1440", cover: "colour", ls: { hide: 1 }, steps: [COVERRECT, { eval: "1", wait: 5500 }, COVERRECT] });
  await run("r04", "idle-hover", { vp: "d1440", cover: "colour", ls: { hide: 1 }, steps: [{ eval: "1", wait: 5500 }, HOVER, COVERRECT] });
  await run("r05", "grid-full-top", { vp: "d1440", cover: "colour", ...g, ls: { grid: 1, place: "full", vert: "top" } });
  await run("r05", "grid-full-top", { vp: "l844", cover: "colour", ...g, ls: { grid: 1, place: "full", vert: "top" } });
  await run("r06", "record", { vp: "l760", cover: "colour", ls: { style: "record" } });
  await run("r06", "record", { vp: "l760", theme: "light", cover: "colour", ls: { style: "record" } });
  await run("r07", "display", { vp: "l760", cover: "colour", steps: [DISP, MENUFIT] });
  await run("r08", "display", { vp: "n900", theme: "light", cover: "colour", steps: [DISP, MENUFIT] });
  await run("r09", "timing", { vp: "p390", cover: "colour", steps: OVFTIMING });
  await run("r09", "timing", { vp: "d1440", cover: "colour", steps: OVFTIMING });
  await run("r10", "display", { vp: "p390", cover: "colour", steps: [DISP, MENUFIT] });
  await run("r10", "display", { vp: "d1440", cover: "colour", steps: [DISP, MENUFIT] });
  await run("r11", "ambient-light", { vp: "d1440", theme: "light", cover: "colour", ls: { style: "record", spin: "still" } });
  await run("r13", "ring-light", { vp: "d1440", theme: "light", cover: "colour", ...g, ls: { ring: "strong" } });
  await run("r14", "yellow-light", { vp: "l844", theme: "light", cover: "yellow" });
  await run("r14", "yellow-light", { vp: "d1440", theme: "light", cover: "yellow" });
  await run("r15", "none", { vp: "d1440", cover: null });
  await run("r15", "none", { vp: "p390", cover: null });
  await run("r16", "radio", { vp: "p390", cover: "logo", radio: "station" });
  await run("r16", "radio", { vp: "d1440", cover: "logo", radio: "station" });
  await run("r18", "phone-white", { vp: "p390", theme: "light", cover: "white" });
  await run("r19", "tablet", { vp: "t768", cover: "colour" });
  await run("r24", "side-lyrics", { vp: "d1440", cover: "colour", ls: { side: 1 } });
  await run("r31", "np-queue", { vp: "p390", theme: "light", cover: "colour", steps: [{ eval: "[...document.querySelectorAll('button,[role=tab]')].find(b=>b.textContent.trim()==='Queue'&&b.getBoundingClientRect().width>0)?.click()", wait: 1500 }] });
  await run("r23", "bar", { vp: "d1440", theme: "light", open: false, cover: "colour" });
};
sets.X = async () => { await shoot("probe-radio", { vp: "p390", cover: "logo", radio: "station", steps: [{ eval: "(()=>{const r=[];for(const e of document.querySelectorAll('body *')){const b=e.getBoundingClientRect();const cs=getComputedStyle(e);if(b.width>300&&b.height<=3&&b.top>400&&b.top<440)r.push('H '+(e.className?.baseVal??e.className)+' '+e.tagName+' '+Math.round(b.top)+' '+cs.backgroundColor);if(parseFloat(cs.borderTopWidth)>0&&cs.borderTopStyle!=='none'&&b.top>380&&b.top<460&&b.width>300)r.push('B '+(e.className?.baseVal??e.className)+' '+e.tagName+' '+Math.round(b.top)+' '+cs.borderTopColor);const bs=cs.boxShadow;if(bs!=='none'&&b.bottom>420&&b.bottom<432&&b.width>300)r.push('S '+e.className+' '+bs.slice(0,60));}return r.join(' | ')})()", print: true, wait: 50 }] }); };
sets.Y = async () => { await shoot("probe-queue", { vp: "p390", theme: "light", cover: "colour", steps: [{ eval: "[...document.querySelectorAll('button,[role=tab]')].find(b=>b.textContent.trim()==='Queue'&&b.getBoundingClientRect().width>0)?.click()", wait: 1500 }, { eval: "(()=>{const sh=document.querySelector('.app-shell');const h=document.querySelector('.player-panel-host');const cs=getComputedStyle(sh);return [sh.className.replace(/\\s+/g,' '),cs.getPropertyValue('--cover-glass'),cs.getPropertyValue('--cover-accent'),sh.getAttribute('style')?.slice(0,200),h?getComputedStyle(h).backgroundColor:'nohost',h?h.className:''].join(' || ')})()", print: true, wait: 50 }] }); };
await sets[SET]();
process.exit(0);
