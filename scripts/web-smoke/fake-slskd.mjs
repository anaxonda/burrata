// A fake slskd for browser smoke runs: it answers searches with the files it
// was given and "downloads" them into a temp folder. Nothing here talks to the
// network beyond loopback, and it never touches a real Soulseek service.
import fs from "node:fs";
import http from "node:http";
import path from "node:path";

/**
 * @param {{ downloads: string, files: { name: string, bytes: Buffer }[], queuedPolls?: number }} options
 *   `queuedPolls`: how many status polls of a transfer say "queued" before it completes.
 */
export async function startFakeSlskd({ downloads, files, queuedPolls = 3 }) {
  const batches = new Map(); // id -> { filename, polls }
  const state = { enqueued: 0, searches: 0 };
  const responses = () => [{
    username: "peer", hasFreeUploadSlot: true, queueLength: 0, uploadSpeed: 1_000_000,
    files: files.map((f) => ({ filename: f.name, size: f.bytes.length, length: 2.0, bitRate: 128 })),
  }];
  const json = (res, body, status = 200) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(body)); };
  const server = http.createServer((req, res) => {
    const url = new URL(req.url, "http://x");
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      const body = chunks.length ? (() => { try { return JSON.parse(Buffer.concat(chunks).toString()); } catch { return {}; } })() : {};
      const p = url.pathname;
      let m;
      if (p === "/api/v0/application/version") return json(res, "0.0.0");
      if (p === "/api/v0/searches" && req.method === "POST") { state.searches++; return json(res, {}); }
      if ((m = p.match(/^\/api\/v0\/searches\/([^/]+)\/responses$/))) return json(res, responses());
      if ((m = p.match(/^\/api\/v0\/searches\/([^/]+)$/))) {
        if (req.method === "GET") return json(res, { id: m[1], state: "Completed, Succeeded", isComplete: true, responseCount: 1, fileCount: files.length, responses: responses() });
        res.writeHead(204); return res.end();
      }
      if (p === "/api/v0/transfers/downloads/batches" && req.method === "POST") {
        state.enqueued++;
        // A real slskd names the same transfer when the batch is queued and on every later poll.
        const transferId = crypto.randomUUID();
        batches.set(body.id, { filename: body.files[0].filename, polls: 0, transferId });
        return json(res, { batch: { transfers: [{ id: transferId }] } });
      }
      if ((m = p.match(/^\/api\/v0\/transfers\/downloads\/batches\/([^/]+)$/))) {
        const batch = batches.get(m[1]);
        if (!batch) { res.writeHead(404); return res.end(); }
        const tid = batch.transferId;
        if (batch.polls++ < queuedPolls) return json(res, { batch: { transfers: [{ id: tid, username: "peer", filename: batch.filename, state: "Queued, Remotely", percentComplete: 0.0 }] } });
        const file = files.find((f) => f.name === batch.filename);
        const dir = path.join(downloads, m[1]);
        fs.mkdirSync(dir, { recursive: true });
        fs.writeFileSync(path.join(dir, batch.filename.split("\\").pop()), file.bytes);
        return json(res, { batch: { transfers: [{ id: tid, username: "peer", filename: batch.filename, size: file.bytes.length, state: "Completed, Succeeded", percentComplete: 100.0, bytesTransferred: file.bytes.length }] } });
      }
      if (/^\/api\/v0\/transfers\/downloads\/[^/]+\/[^/]+$/.test(p)) { res.writeHead(204); return res.end(); }
      if (/\/position$/.test(p)) return json(res, 1);
      if (p === "/api/v0/shares") return json(res, { local: [] });
      res.writeHead(404); res.end();
    });
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${server.address().port}`, state, close: () => server.close() };
}
