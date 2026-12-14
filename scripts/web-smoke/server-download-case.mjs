// Shared browser case: download on the server through the web UI against a
// fake slskd (loopback only; never a real Soulseek, Lidarr or Jellyfin).
// Library connectors are not configured, so a finished download reads
// "Done" (no import status is ever reported).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { startFakeSlskd } from "./fake-slskd.mjs";

export async function serverDownloadCase({ B, check, say, sleep, W, shot, daemon, base, phone = false, tap }) {
  const click = tap || ((sel) => B.click(`document.querySelector(${JSON.stringify(sel)})`));
  const media = path.join(W, "slskd-media");
  fs.mkdirSync(media, { recursive: true });
  const files = [["Wanted One", 1], ["Wanted Two", 2]].map(([title, n]) => {
    const f = path.join(media, `${n}.wav`);
    execFileSync("ffmpeg", ["-v", "error", "-y", "-f", "lavfi", "-i", `sine=frequency=${220 * n}:sample_rate=8000`, "-t", "2", "-ac", "1", f]);
    return { name: `Music\\Fixture Artist\\Fixture Album\\0${n} - Fixture Artist - ${title}.wav`, bytes: fs.readFileSync(f) };
  });
  const downloads = path.join(W, "slskd-downloads");
  const musicDir = path.join(W, "server-music"); // set at seed time (--music), not settable by tools
  fs.mkdirSync(downloads, { recursive: true });
  fs.mkdirSync(musicDir, { recursive: true });
  const slskd = await startFakeSlskd({ downloads, files, queuedPolls: 6 });
  try {
    // Settings need a manage-scope call, which a paired browser lacks: use this temp daemon's own
    // full automation token (its discovery file, loopback only) for the setup calls.
    const token = JSON.parse(fs.readFileSync(path.join(W, "data", "automation.json"), "utf8")).token;
    const manage = async (name, args) => (await fetch(base + "/v1/call", { method: "POST", headers: { "content-type": "application/json", authorization: `Bearer ${token}` }, body: JSON.stringify({ name, arguments: args }) })).json();
    // Point the isolated daemon at the fake service (the key stays in memory).
    const saved = await manage("save_connections", { settings: { slskd: { enabled: true, baseUrl: slskd.url, downloadsPath: downloads } }, slskdApiKey: "smoke-key", sessionOnly: true });
    check("fake slskd connection saved", saved.isError !== true, JSON.stringify(saved).slice(0, 200));
    await B.eval("location.reload()"); await sleep(1500);
    await B.waitFor(`document.body.innerText.includes("Wanted One")`, "wanted tracks in the library");

    // Track row -> Download options -> the server -> download.
    await B.eval(`(()=>{const li=[...document.querySelectorAll('li[data-track-index]')].find(e=>e.textContent.includes('Wanted One'));li.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,clientX:200,clientY:200}));return true})()`);
    await sleep(500);
    await B.waitFor(`[...document.querySelectorAll('button')].some(b=>b.textContent.trim().startsWith('Download options'))`, "Download options in the row menu");
    await B.eval(`[...document.querySelectorAll('button')].find(b=>b.textContent.trim().startsWith('Download options')).click()`);
    await B.waitFor(`!!document.querySelector('dialog.download-sheet') && document.querySelectorAll('dialog.download-sheet .candidate').length>0`, "slskd candidates in the download dialog");
    check("dialog says the download goes to the server", await B.eval(`/server/i.test(document.querySelector('dialog.download-sheet .download-destination-note')?.textContent||'')`));
    check("dialog offers 'Download on the server'", await B.eval(`[...document.querySelectorAll('dialog.download-sheet footer button')].some(b=>b.textContent.trim()==='Download on the server')`));
    check("no device-only options (tags, folder) for a server download", await B.eval(`!document.querySelector('dialog.download-sheet .download-tags, dialog.download-sheet .download-directory')`));
    await shot("server-download-dialog");
    await B.eval(`[...document.querySelectorAll('dialog.download-sheet footer button')].find(b=>b.textContent.trim()==='Download on the server').click()`);

    // Progress in the Downloads list (the sidebar's Downloads entry opens the page; each download is a row with its status).
    await sleep(600);
    await B.eval(`[...document.querySelectorAll('.playlist-card')].find(b=>b.textContent.includes('Downloads')).click()`);
    await B.waitFor(`!!document.querySelector('.download-row')`, "a server download row", 15000).catch(async (e) => {
      await shot("server-download-missing-row");
      say("page text: " + (await B.eval(`document.body.innerText.slice(0, 600)`)).replace(/\s+/g, " "));
      throw e;
    });
    const seen = new Set();
    const end = Date.now() + 60000;
    let phase = "";
    while (Date.now() < end) {
      phase = await B.eval(`document.querySelector('.download-row')?.dataset.status||''`);
      if (phase) seen.add(phase);
      if (phase === "done" || phase === "failed") break;
      await sleep(300);
    }
    say(`phases seen in the UI: ${[...seen].join(" -> ")}`);
    if (phase === "failed") say("entry text: " + (await B.eval(`document.querySelector('.download-row')?.innerText||''`)).replace(/\s+/g, " ") + " | notice: " + (await B.eval(`document.querySelector('[role=alert],.notice,.error')?.innerText||''`)));
    if (phase === "failed") say("failed operations: " + JSON.stringify((await manage("list_download_operations", {})).content?.[0]?.text ?? "").slice(0, 1500));
    check("server download reaches Done (connectors disabled)", phase === "done", phase);
    check("it showed queued or downloading on the way", seen.has("queued") || seen.has("downloading"), [...seen].join(","));
    check("the file arrived in the server's music folder", fs.readdirSync(musicDir, { recursive: true }).some((f) => /Wanted One/.test(String(f))));
    check("the fake slskd saw one transfer", slskd.state.enqueued === 1, String(slskd.state.enqueued));
    await shot("server-download-done");
    check("the row reads Done and names the server", await B.eval(`/Done · On /.test(document.querySelector('.download-row-status')?.textContent||'')`), await B.eval(`document.querySelector('.download-row-status')?.textContent||''`));
  } finally {
    slskd.close();
  }
}
