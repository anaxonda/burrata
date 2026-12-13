// Direct app link: the companion talks to a Burrata app's loopback daemon (or a paired Burrata
// server) over HTTP (/v1/pair/device, /v1/call) instead of the desktop native-messaging host.
// This is the only transport on browsers without native messaging (Firefox for
// Android). Only the manual page-import tools are used; the queue-based
// browser-assisted flows, context menus and YouTube handoff stay desktop-only.
(() => {
  const DEFAULT_PORT = 7438;
  const PAIR_PATH = '/v1/pair/device';
  const CALL_PATH = '/v1/call';
  // The exact daemon tools this transport calls. extension/tests/contract.test.mjs
  // pins every name and argument against crates/burrata-service/data/commands.json.
  const TOOLS = Object.freeze({
    capabilities: 'get_capabilities',
    previewSnapshot: 'preview_browser_snapshot',
    previewUrl: 'preview_collection_import',
    apply: 'apply_collection_import',
    listPlaylists: 'list_playlists',
  });

  class LinkError extends Error {
    constructor(message, code) { super(message); this.code = code || 'FAILED'; }
  }

  // Accepts "7438", "127.0.0.1", "127.0.0.1:7438", "http://127.0.0.1:7438/" or an https server such
  // as "https://burrata.example.ts.net:7437". Plain http is for loopback only, so a token never
  // crosses a network in clear text; a remote Burrata server needs a browser-trusted certificate.
  function normalizeBase(input) {
    let text = String(input ?? '').trim();
    if (!text) text = String(DEFAULT_PORT);
    if (/^\d{1,5}$/.test(text)) text = `127.0.0.1:${text}`;
    if (!/^[a-z][a-z0-9+.-]*:\/\//i.test(text)) text = `http://${text}`;
    let url;
    try { url = new URL(text); } catch { throw new LinkError('Enter the app address as 127.0.0.1:7438 or https://host:port.', 'INVALID_ARGUMENT'); }
    const host = url.hostname.toLowerCase();
    const loopback = ['127.0.0.1', 'localhost', '[::1]'].includes(host);
    if (!((url.protocol === 'http:' && loopback) || (url.protocol === 'https:' && host))
        || url.username || url.password || (url.pathname !== '/' && url.pathname !== '') || url.search || url.hash) {
      throw new LinkError('Use http://127.0.0.1:<port> for this device, or https://host:port for a Burrata server.', 'INVALID_ARGUMENT');
    }
    return `${url.protocol}//${host}:${url.port || (url.protocol === 'https:' ? 443 : DEFAULT_PORT)}`;
  }

  // The match pattern the browser needs for a base address (patterns ignore the port).
  function hostPermission(base) {
    const url = new URL(normalizeBase(base));
    return `${url.protocol}//${url.hostname}/*`;
  }

  async function post(base, path, body, headers, fetcher, timeoutMs) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    let response;
    try {
      response = await fetcher(`${base}${path}`, {
        method: 'POST', credentials: 'omit', redirect: 'error', cache: 'no-store',
        headers: { 'content-type': 'application/json', ...headers },
        body: JSON.stringify(body), signal: controller.signal,
      });
    } catch {
      throw new LinkError('Burrata app is not reachable. Open the app, then check the address and port.', 'UNREACHABLE');
    } finally { clearTimeout(timer); }
    const text = await response.text();
    let json = null;
    try { json = JSON.parse(text); } catch { /* reported below */ }
    return { status: response.status, json };
  }

  // Redeem a one-time owner pairing code for a device token (owner tier of the app).
  async function pair(baseInput, code, fetcher = globalThis.fetch.bind(globalThis), name = 'Browser companion') {
    const base = normalizeBase(baseInput);
    const clean = String(code ?? '').trim();
    if (!clean) throw new LinkError('Enter the pairing code shown in the Burrata app.', 'INVALID_ARGUMENT');
    const { status, json } = await post(base, PAIR_PATH, { code: clean, name }, {}, fetcher, 15000);
    if (status !== 200 || typeof json?.token !== 'string' || !json.token) {
      const message = json?.error?.message || json?.message || `Pairing refused (${status}).`;
      throw new LinkError(message, json?.error?.code || 'UNAUTHORIZED');
    }
    return { base, token: json.token, deviceId: json.deviceId || '', tier: json.tier || '' };
  }

  async function callTool(link, name, args, fetcher = globalThis.fetch.bind(globalThis), timeoutMs = 120000) {
    if (!link?.base || !link?.token) throw new LinkError('Link this browser to the Burrata app first.', 'UNAUTHORIZED');
    const base = normalizeBase(link.base);
    const { status, json } = await post(base, CALL_PATH, { name, arguments: args ?? {} },
      { authorization: `Bearer ${link.token}` }, fetcher, timeoutMs);
    if (status === 401) throw new LinkError('The Burrata app no longer accepts this link. Link it again.', 'UNAUTHORIZED');
    if (!json || typeof json !== 'object') throw new LinkError(`Unexpected reply from the Burrata app (${status}).`, 'FAILED');
    if (json.isError) {
      const error = json.structuredContent?.error || {};
      throw new LinkError(error.message || json.content?.[0]?.text || 'Burrata refused the request.', error.code || 'FAILED');
    }
    return json.structuredContent?.result;
  }

  // Maps the native-messaging message shapes the companion already uses onto
  // daemon tools, returning the same `{ok, result|collections}` replies.
  async function handle(message, link, fetcher = globalThis.fetch.bind(globalThis)) {
    switch (message?.type) {
      case 'heartbeat':
        await callTool(link, TOOLS.capabilities, {}, fetcher, 15000);
        return { ok: true };
      case 'listTargetCollections': {
        const collections = [];
        for (let offset = 0; offset < 1000; offset += 100) {
          const page = await callTool(link, TOOLS.listPlaylists, { limit: 100, offset }, fetcher, 30000);
          for (const item of page?.items || []) {
            const playlist = item?.playlist;
            if (typeof playlist?.id === 'string' && typeof playlist?.name === 'string') collections.push({ id: playlist.id, name: playlist.name });
          }
          if (!page?.hasMore) break;
        }
        return { ok: true, collections };
      }
      case 'applyImportPreview':
        return { ok: true, result: await callTool(link, TOOLS.apply, { previewId: message.previewId }, fetcher) };
      case 'import':
      case 'importAlbumCollection': {
        const preview = message.type === 'import'
          ? await callTool(link, TOOLS.previewSnapshot, { snapshot: message.snapshot }, fetcher)
          : await callTool(link, TOOLS.previewUrl, { url: message.sourceUrl, albumUrls: message.albumUrls }, fetcher);
        if (message.preview) return { ok: true, result: preview };
        if (typeof preview?.previewId !== 'string') throw new LinkError('Burrata did not return an import preview.', 'FAILED');
        return { ok: true, result: await callTool(link, TOOLS.apply, { previewId: preview.previewId }, fetcher) };
      }
      default:
        throw new LinkError('This action needs the Burrata desktop app browser host.', 'UNSUPPORTED');
    }
  }

  globalThis.BurrataDaemonTransport = { DEFAULT_PORT, PAIR_PATH, CALL_PATH, TOOLS, LinkError, normalizeBase, hostPermission, pair, callTool, handle };
})();
