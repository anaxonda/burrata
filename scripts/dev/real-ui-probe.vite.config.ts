// Test-only vite config for scripts/dev/real-ui-check.py: the normal config plus a tiny DOM probe.
// The page polls /__probe/job; the harness POSTs /__probe/call {fn,args} and gets the page's answer.
// Only ever served by the harness's private vite on an isolated profile; never part of a build.
import { mergeConfig, type Plugin } from "vite";
import base from "../../vite.config";

const PROBE_JS = `
(() => {
  const rect = el => { const r = el.getBoundingClientRect(); return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; };
  const info = el => ({ tag: el.tagName.toLowerCase(), cls: String(el.className?.baseVal ?? el.className ?? ""), text: (el.innerText ?? el.textContent ?? "").trim().replace(/\\s+/g, " ").slice(0, 120),
    aria: el.getAttribute("aria-label"), role: el.getAttribute("role"), title: el.getAttribute("title"), disabled: !!el.disabled, rect: rect(el),
    visible: !!(el.offsetWidth || el.offsetHeight || el.getClientRects().length) });
  const all = sel => Array.from(document.querySelectorAll(sel));
  const byText = (sel, re) => all(sel).filter(el => new RegExp(re, "i").test((el.innerText ?? el.textContent ?? "").trim()));
  // First Library rows this page load painted (to see a cached page appear before the live one).
  window.__firstRows = null;
  new MutationObserver(() => {
    if (window.__firstRows) return;
    const rows = Array.from(document.querySelectorAll("ol.shared-track-list li"));
    if (rows.length) window.__firstRows = { n: rows.length, at: Math.round(performance.now()), texts: rows.slice(0, 3).map(el => (el.innerText ?? "").trim().replace(/\\s+/g, " ").slice(0, 100)) };
  }).observe(document, { childList: true, subtree: true });
  const CACHE_KEY = "burrata.libraryFirstPage.v1";
  const fns = {
    firstRows: () => window.__firstRows,
    cacheSize: () => localStorage.getItem(CACHE_KEY)?.length ?? null,
    markCache: () => { const entry = JSON.parse(localStorage.getItem(CACHE_KEY)); for (const track of entry.tracks) track.title = "CACHED-MARKER " + track.title; localStorage.setItem(CACHE_KEY, JSON.stringify(entry)); return entry.tracks.length; },
    q: (sel, limit = 50) => all(sel).slice(0, limit).map(info),
    count: sel => all(sel).length,
    qt: (sel, re, limit = 20) => byText(sel, re).slice(0, limit).map(info),
    scroll: sel => { const el = document.querySelector(sel); return el ? { top: el.scrollTop, height: el.scrollHeight, client: el.clientHeight } : null; },
    setScroll: (sel, top) => { const el = document.querySelector(sel); if (el) el.scrollTop = top < 0 ? el.scrollHeight : top; return el ? el.scrollTop : null; },
    scrollIntoView: sel => { const el = document.querySelector(sel); el?.scrollIntoView({ block: "center" }); return !!el; },
    texts: (sel, limit = 400, width = 100) => all(sel).slice(0, limit).map(el => (el.innerText ?? "").trim().replace(/\\s+/g, " ").slice(0, width)),
    cls: (sel, limit = 400) => all(sel).slice(0, limit).map(el => String(el.className?.baseVal ?? el.className)),
    text: sel => document.querySelector(sel)?.innerText ?? "",
    attr: (sel, name) => document.querySelector(sel)?.getAttribute(name) ?? null,
    attrs: (sel, name, limit = 400) => all(sel).slice(0, limit).map(el => el.getAttribute(name)),
    title: () => document.title,
    html: (sel, max = 4000) => (document.querySelector(sel)?.outerHTML ?? "").slice(0, max),
    win: () => ({ w: innerWidth, h: innerHeight, sx: screenX, sy: screenY, ox: outerWidth - innerWidth, oy: outerHeight - innerHeight }),
  };
  (async () => { for (;;) { try {
    const job = await (await fetch("/__probe/job")).json();
    if (job.id) { let out; try { out = { ok: true, value: await fns[job.fn](...(job.args ?? [])) }; } catch (e) { out = { ok: false, error: String(e) }; }
      await fetch("/__probe/result", { method: "POST", body: JSON.stringify({ id: job.id, ...out }) }); continue; }
  } catch {} await new Promise(r => setTimeout(r, 100)); } })();
})();
`;

function probe(): Plugin {
  let seq = 0;
  const jobs: { id: number; fn: string; args: unknown[] }[] = [];
  const waiting = new Map<number, (v: string) => void>();
  const body = (req: NodeJS.ReadableStream) => new Promise<string>(done => { let s = ""; req.on("data", c => (s += c)); req.on("end", () => done(s)); });
  return {
    name: "burrata-real-ui-probe",
    transformIndexHtml: () => [{ tag: "script", attrs: { src: "/__probe.js" }, injectTo: "head" }],
    configureServer(server) {
      server.middlewares.use(async (req, res, next) => {
        const url = req.url ?? "";
        if (url === "/__probe.js") { res.setHeader("content-type", "text/javascript"); res.end(PROBE_JS); return; }
        if (url === "/__probe/job") { await new Promise(r => setTimeout(r, 40)); res.setHeader("content-type", "application/json"); res.end(JSON.stringify(jobs.shift() ?? {})); return; }
        if (url === "/__probe/result") { const r = JSON.parse(await body(req)); waiting.get(r.id)?.(JSON.stringify(r)); waiting.delete(r.id); res.end("{}"); return; }
        if (url === "/__probe/call") {
          const { fn, args } = JSON.parse(await body(req)); const id = ++seq; jobs.push({ id, fn, args });
          const timer = setTimeout(() => { waiting.delete(id); res.end(JSON.stringify({ ok: false, error: "probe timeout" })); }, 15000);
          waiting.set(id, v => { clearTimeout(timer); res.setHeader("content-type", "application/json"); res.end(v); });
          return;
        }
        next();
      });
    },
  };
}

export default mergeConfig(base, { plugins: [probe()] });
