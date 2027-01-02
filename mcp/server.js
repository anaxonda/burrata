import { createHmac, randomBytes, timingSafeEqual } from 'node:crypto';
import { constants } from 'node:fs';
import { lstat, open } from 'node:fs/promises';
import { homedir } from 'node:os';
import { basename, posix, win32 } from 'node:path';
import { isIP } from 'node:net';
import { isDeepStrictEqual } from 'node:util';
import { Server, fromJsonSchema } from '@modelcontextprotocol/server';
import { serveStdio } from '@modelcontextprotocol/server/stdio';
import { AjvJsonSchemaValidator } from '@modelcontextprotocol/server/validators/ajv';

const VERSION = '0.1.2';
const DEFAULT_SCHEMA = { type: 'object', properties: {}, additionalProperties: false };
const BRIDGE_STATUS = {
  name: 'get_bridge_status',
  description: 'Check the MCP bridge and refresh its authenticated Burrata tool registry. If your client still shows an old tool list, refresh its tools or reconnect.',
  inputSchema: DEFAULT_SCHEMA,
  annotations: { readOnlyHint: true },
};
const CONNECTED_POLL_MS = 30_000;
const FIRST_RECONNECT_POLL_MS = 5_000;
const MAX_RECONNECT_POLL_MS = 60_000;
// `/v1/commands` is the detailed listing (timeouts, annotations); older apps
// only serve the plain `/automation/tools` list.
const REGISTRY_ENDPOINT = '/v1/commands';
const LEGACY_REGISTRY_ENDPOINT = '/automation/tools';
export const REGISTRY_TIMEOUT_MS = 5_000;
export const CALL_TIMEOUT_MS = 65_000;
export const MAX_RESPONSE_BYTES = 10 * 1024 * 1024;
export const MAX_STRUCTURED_RESULT_BYTES = 4 * 1024 * 1024;
export const MAX_RESULT_TEXT_CHARS = 16_000;

export function defaultDiscoveryPath(env = process.env, platform = process.platform, home = homedir()) {
  if (env.BURRATA_AUTOMATION_FILE) return env.BURRATA_AUTOMATION_FILE;
  const path = platform === 'win32' ? win32 : posix;
  const appData = platform === 'win32'
    ? (env.APPDATA || path.join(home, 'AppData', 'Roaming'))
    : platform === 'darwin'
      ? path.join(home, 'Library', 'Application Support')
      : (env.XDG_DATA_HOME || path.join(home, '.local', 'share'));
  return path.join(appData, 'org.burrata.discovery', 'automation.json');
}

function validateDiscovery(value) {
  if (!value || typeof value !== 'object' || typeof value.url !== 'string' || typeof value.token !== 'string' || value.token.length < 32 || !/^[A-Za-z0-9._~+/-]+=*$/.test(value.token)) {
    throw new Error('PLAYER_NOT_RUNNING');
  }
  let endpoint;
  try { endpoint = new URL(value.url); } catch { throw new Error('PLAYER_NOT_RUNNING'); }
  const host = endpoint.hostname.replace(/^\[|\]$/g, '');
  const loopback = host === 'localhost' || host === '::1' || (isIP(host) === 4 && host.startsWith('127.'));
  if (endpoint.protocol !== 'http:' || !loopback || endpoint.username || endpoint.password || !endpoint.port || !['', '/', '/automation', '/automation/'].includes(endpoint.pathname) || endpoint.search || endpoint.hash) {
    throw new Error('PLAYER_NOT_RUNNING');
  }
  return { baseUrl: endpoint.origin, token: value.token };
}

// The record is taken only from a plain file of this user that nobody else can read.
// Windows keeps that in an access list Node cannot read; a link is still refused there.
async function readPrivate(file) {
  if ((await lstat(file)).isSymbolicLink()) throw new Error('link');
  const handle = await open(file, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0) | (constants.O_NONBLOCK ?? 0));
  try {
    const found = await handle.stat();
    const foreign = process.getuid && (found.uid !== process.getuid() || (found.mode & 0o077) !== 0);
    if (!found.isFile() || foreign || found.size > 16 * 1024) throw new Error('unsafe');
    return await handle.readFile('utf8');
  } finally {
    await handle.close();
  }
}

// A separate player's file outlives a crash, and another program may then listen on its port. So
// the listener proves that it holds the token before the token is sent to it.
async function proveListener({ baseUrl, token }) {
  try {
    const nonce = randomBytes(32);
    const reply = await (await fetch(`${baseUrl}/v1/window/hello?nonce=${nonce.toString('hex')}`, {
      redirect: 'error',
      signal: AbortSignal.timeout(2000),
    })).json();
    const port = Buffer.alloc(2);
    port.writeUInt16BE(Number(new URL(baseUrl).port));
    const expected = createHmac('sha256', token)
      .update(Buffer.concat([Buffer.from('burrata-tool-hello'), nonce, port,
        Buffer.from(`${reply.server?.appVersion ?? ''}/${reply.server?.buildId ?? ''}`)]))
      .digest();
    const proof = Buffer.from(String(reply.toolProof), 'hex');
    if (proof.length !== expected.length || !timingSafeEqual(proof, expected)) throw new Error('unproven');
  } catch {
    throw new Error('PLAYER_NOT_RUNNING');
  }
}

export async function readDiscovery(file = defaultDiscoveryPath()) {
  let value;
  try { value = JSON.parse(await readPrivate(file)); } catch { throw new Error('PLAYER_NOT_RUNNING'); }
  // An older player's token is a lasting one: never send it.
  const current = Number.isInteger(value?.pid) && value.pid > 0 && ['app', 'server'].includes(value.identity)
    && typeof value.token === 'string' && /^[0-9a-fA-F]{64}$/.test(value.token);
  if (value && typeof value.url === 'string' && !current) throw new Error('PLAYER_OUTDATED');
  const discovery = validateDiscovery(value);
  // Only a separate player's file has a value for its window.
  if (typeof value.windowToken === 'string') await proveListener(discovery);
  return discovery;
}

function appErrorResult(code) {
  const safeCode = typeof code === 'string' && /^[A-Z0-9_]{1,80}$/.test(code) ? code : 'BURRATA_UNAVAILABLE';
  const messages = {
    PLAYER_NOT_RUNNING: 'Burrata is not running. Start Burrata and try again.',
    PLAYER_OUTDATED: 'Restart Burrata, then try again.',
    REQUEST_TIMEOUT: 'Burrata did not respond before the request timeout. Check the operation status before repeating it.',
    NETWORK_UNAVAILABLE: 'Check get_bridge_status for the local app connection, then refresh the Burrata tool list.',
    DISCOVERY_CHANGED: 'The Burrata connection changed. Check get_bridge_status and refresh the tool list before trying again.',
    CALL_OUTCOME_UNKNOWN: 'The Burrata connection or tool access changed after the request was sent. Check operation status before repeating it.',
    TOOL_UNAVAILABLE: 'Refresh the Burrata tool list. If your client caches tools, reconnect Burrata in the client.',
    INVALID_ARGUMENTS: 'Check your arguments against the current Burrata tool schema. Refresh the tool list if it changed.',
    RESULT_TOO_LARGE: 'The result exceeded the bridge size limit. Check operation status before repeating the request.',
  };
  const safeMessage = messages[safeCode] ?? 'Burrata automation request failed.';
  return {
    content: [{ type: 'text', text: `${safeCode}: ${safeMessage}` }],
    structuredContent: { code: safeCode, message: safeMessage },
    isError: true,
  };
}

function redactToken(value, token) {
  if (typeof value === 'string') return value.split(token).join('[redacted]');
  if (Array.isArray(value)) return value.map((item) => redactToken(item, token));
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, item]) => [redactToken(key, token), redactToken(item, token)]));
  return value;
}

// Per-tool call timeouts come from the app's command registry (`timeoutMs`
// in GET /v1/commands); tools without one use CALL_TIMEOUT_MS.
export function requestTimeoutFor(endpoint, toolName, toolTimeouts = {}) {
  if (endpoint === REGISTRY_ENDPOINT || endpoint === LEGACY_REGISTRY_ENDPOINT) return REGISTRY_TIMEOUT_MS;
  const timeoutMs = toolName === undefined ? undefined : toolTimeouts[toolName];
  return Number.isInteger(timeoutMs) && timeoutMs > 0 ? timeoutMs : CALL_TIMEOUT_MS;
}

export function requestErrorCode(error) {
  const chain = [];
  for (let current = error; current && !chain.includes(current); current = current.cause) chain.push(current);
  if (chain.some((item) => item.code === 'RESPONSE_TOO_LARGE')) return 'RESULT_TOO_LARGE';
  if (chain.some((item) => item.name === 'TimeoutError' || item.name === 'AbortError' || item.code === 'ETIMEDOUT' || (typeof item.code === 'string' && item.code.includes('TIMEOUT')))) return 'REQUEST_TIMEOUT';
  if (chain.some((item) => item.code === 'ECONNREFUSED')) return 'PLAYER_NOT_RUNNING';
  return 'NETWORK_UNAVAILABLE';
}

export async function apiRequest(discovery, endpoint, options = {}, dependencies = {}) {
  const fetcher = dependencies.fetchImpl ?? fetch;
  const timeoutMs = dependencies.timeoutMs ?? requestTimeoutFor(endpoint, dependencies.toolName, dependencies.toolTimeouts);
  const timeoutSignal = AbortSignal.timeout(timeoutMs);
  const response = await fetcher(`${discovery.baseUrl}${endpoint}`, {
    ...options,
    redirect: 'error',
    signal: dependencies.signal ? AbortSignal.any([timeoutSignal, dependencies.signal]) : timeoutSignal,
    headers: {
      authorization: `Bearer ${discovery.token}`,
      ...(options.body ? { 'content-type': 'application/json' } : {}),
      ...options.headers,
    },
  });
  const contentLength = Number(response.headers.get('content-length'));
  if (Number.isFinite(contentLength) && contentLength > MAX_RESPONSE_BYTES) {
    throw Object.assign(new Error('Response too large'), { code: 'RESPONSE_TOO_LARGE' });
  }
  const raw = await response.text();
  if (Buffer.byteLength(raw, 'utf8') > MAX_RESPONSE_BYTES) {
    throw Object.assign(new Error('Response too large'), { code: 'RESPONSE_TOO_LARGE' });
  }
  let payload;
  try { payload = JSON.parse(raw); } catch { payload = null; }
  return { response, payload };
}

function invalidRegistry() {
  return Object.assign(new Error('Invalid Burrata automation tool registry'), { code: 'INVALID_REGISTRY' });
}

function registryTag(response) {
  const tag = response.headers.get('etag');
  return tag && tag.length <= 128 && /^(?:W\/)?"[!#-~]*"$/.test(tag) ? tag : undefined;
}

async function fetchAppToolRegistry(discovery, signal, etag) {
  const options = { headers: {
    'x-burrata-available-tools': '1',
    ...(etag ? { 'if-none-match': etag } : {}),
  } };
  let { response, payload } = await apiRequest(discovery, REGISTRY_ENDPOINT, options, { signal });
  const detailed = response.status !== 404;
  if (response.status === 304) {
    if (!etag || registryTag(response) !== etag) throw invalidRegistry();
    return null;
  }
  // An app without the detailed listing answers 404; any other failure is real.
  if (!detailed) ({ response, payload } = await apiRequest(discovery, LEGACY_REGISTRY_ENDPOINT, {}, { signal }));
  if (!response.ok) {
    const code = payload?.code === 'PLAYER_NOT_RUNNING' || payload?.error?.code === 'PLAYER_NOT_RUNNING'
      ? 'PLAYER_NOT_RUNNING' : 'NETWORK_UNAVAILABLE';
    throw Object.assign(new Error(code), { code, status: response.status });
  }
  if (!payload || !Array.isArray(payload.tools)) throw invalidRegistry();
  const names = new Set();
  for (const tool of payload.tools) {
    if (!tool || typeof tool.name !== 'string' || !/^[a-zA-Z0-9_.-]{1,128}$/.test(tool.name) || names.has(tool.name)) {
      throw invalidRegistry();
    }
    if (typeof tool.description !== 'string' || !tool.description || (tool.inputSchema != null && (typeof tool.inputSchema !== 'object' || Array.isArray(tool.inputSchema)))) {
      throw invalidRegistry();
    }
    if (tool.timeoutMs != null && (!Number.isInteger(tool.timeoutMs) || tool.timeoutMs <= 0)) throw invalidRegistry();
    if (tool.annotations != null && (typeof tool.annotations !== 'object' || Array.isArray(tool.annotations))) throw invalidRegistry();
    names.add(tool.name);
  }
  return { tools: payload.tools, etag: detailed ? registryTag(response) : undefined };
}

export async function fetchToolRegistry(discoveryPath = defaultDiscoveryPath()) {
  const listing = await fetchAppToolRegistry(await readDiscovery(discoveryPath));
  return listing.tools;
}

function unavailableRegistry(appConnection, errorCode = 'NETWORK_UNAVAILABLE') {
  return { appConnection, errorCode, tools: new Map(), listing: [BRIDGE_STATUS] };
}

function registryFailure(error) {
  if ([401, 403].includes(error?.status)) return unavailableRegistry('unauthorized');
  if (error?.code === 'INVALID_REGISTRY') return unavailableRegistry('invalid_registry');
  if (error?.code === 'PLAYER_NOT_RUNNING') return unavailableRegistry('app_unavailable', 'PLAYER_NOT_RUNNING');
  const code = requestErrorCode(error);
  if (code === 'PLAYER_NOT_RUNNING') return unavailableRegistry('connection_refused', code);
  if (code === 'REQUEST_TIMEOUT') return unavailableRegistry('timed_out', code);
  return unavailableRegistry('unreachable');
}

async function discoveryStillCurrent(discoveryPath, verified) {
  try {
    const current = await readDiscovery(discoveryPath);
    return current.baseUrl === verified.baseUrl && current.token === verified.token;
  } catch {
    return false;
  }
}

function changedDiscovery() {
  return unavailableRegistry('discovery_changed', 'DISCOVERY_CHANGED');
}

function compileRegistryTools(tools, previous) {
  if (tools.size === previous.size && [...tools].every(([name, tool]) =>
    isDeepStrictEqual(tool.inputSchema, previous.get(name)?.inputSchema))) {
    for (const [name, tool] of tools) tool.validator = previous.get(name).validator;
    return;
  }

  // AJV retains compiled schema objects. A fresh engine for a new schema set
  // releases the old cache and prevents an unchanged $id from reusing old validation.
  const validator = new AjvJsonSchemaValidator();
  const schemasById = new Map();
  try {
    for (const tool of tools.values()) {
      const id = tool.inputSchema.$id;
      if (typeof id === 'string') {
        if (schemasById.has(id) && !isDeepStrictEqual(schemasById.get(id), tool.inputSchema)) {
          throw invalidRegistry();
        }
        schemasById.set(id, tool.inputSchema);
      }
      tool.validator = fromJsonSchema(tool.inputSchema, validator)['~standard'];
    }
  } catch {
    throw invalidRegistry();
  }
}

async function discoverRegistry(discoveryPath, previous, signal) {
  let discovery;
  try { discovery = await readDiscovery(discoveryPath); }
  catch { return unavailableRegistry('discovery_unavailable', 'PLAYER_NOT_RUNNING'); }
  let next;
  try {
    const etag = isDeepStrictEqual(previous.discovery, discovery) ? previous.etag : undefined;
    const fetched = await fetchAppToolRegistry(discovery, signal, etag);
    next = fetched === null ? previous : projectRegistry(discovery, fetched, previous.tools);
  } catch (error) {
    next = registryFailure(error);
  }
  return await discoveryStillCurrent(discoveryPath, discovery) ? next : changedDiscovery();
}

function projectRegistry(discovery, fetched, previousTools) {
  const listing = [];
  const tools = new Map();
  for (const tool of fetched.tools) {
    if (tool.name === BRIDGE_STATUS.name) continue;
    const definition = {
      name: tool.name,
      ...(typeof tool.title === 'string' ? { title: tool.title } : {}),
      description: tool.description,
      inputSchema: tool.inputSchema ?? DEFAULT_SCHEMA,
      ...(tool.annotations ? { annotations: tool.annotations } : tool.scope === 'read' ? { annotations: { readOnlyHint: true } } : {}),
    };
    if (definition.inputSchema.type !== 'object' || JSON.stringify(definition).includes(discovery.token)) {
      throw invalidRegistry();
    }
    listing.push(definition);
    tools.set(tool.name, { inputSchema: definition.inputSchema, timeoutMs: tool.timeoutMs });
  }
  compileRegistryTools(tools, previousTools);
  return { appConnection: 'connected', discovery, etag: fetched.etag, tools, listing: [...listing, BRIDGE_STATUS] };
}

function bridgeStatusResult(appConnection) {
  const registry = appConnection === 'connected' ? 'current' : 'unverified';
  const status = { bridge: 'running', appConnection, registry };
  return { content: [{ type: 'text', text: JSON.stringify(status) }], structuredContent: status };
}

async function callAppTool(name, args, discovery, timeoutMs, signal, onDisconnect) {
  try {
    const { response, payload } = await apiRequest(discovery, '/automation/call', {
      method: 'POST', body: JSON.stringify({ name, arguments: args }),
    }, { timeoutMs, signal });
    const appCode = payload?.code ?? payload?.error?.code ?? payload?.structuredContent?.error?.code;
    if (response.status === 401) onDisconnect(unavailableRegistry('unauthorized'));
    if (appCode === 'PLAYER_NOT_RUNNING') {
      onDisconnect(unavailableRegistry('app_unavailable', appCode));
      return appErrorResult(appCode);
    }
    if (!response.ok || !payload || typeof payload !== 'object') return appErrorResult('NETWORK_UNAVAILABLE');
    if (!Array.isArray(payload.content)) return appErrorResult('BURRATA_UNAVAILABLE');
    const structuredContent = payload.structuredContent === undefined ? undefined : redactToken(payload.structuredContent, discovery.token);
    if (structuredContent !== undefined && Buffer.byteLength(JSON.stringify(structuredContent), 'utf8') > MAX_STRUCTURED_RESULT_BYTES) {
      return appErrorResult('RESULT_TOO_LARGE');
    }
    const content = redactToken(payload.content, discovery.token).slice(0, 20).map((block) => {
      if (block?.type !== 'text' || typeof block.text !== 'string' || block.text.length <= MAX_RESULT_TEXT_CHARS) return block;
      return { ...block, text: `${block.text.slice(0, MAX_RESULT_TEXT_CHARS)}\n[Text shortened; structured content contains the complete result.]` };
    });
    return {
      content,
      ...(structuredContent !== undefined ? { structuredContent } : {}),
      ...(payload.isError === true ? { isError: true } : {}),
    };
  } catch (error) {
    const code = requestErrorCode(error);
    if (code === 'NETWORK_UNAVAILABLE' || code === 'PLAYER_NOT_RUNNING') onDisconnect(registryFailure(error));
    return appErrorResult(code);
  }
}

export const SERVER_INSTRUCTIONS =
  'Burrata music app. For music data use discover_music, search_tracks, search_library, get_playlist, get_release_tracks and get_remote_album_tracks; they never change what the user sees. ' +
  'UI tools (search_ui, navigate_ui and similar, described as "Changes what the user sees in the app") are hidden unless the user enables "Allow agents to drive the UI" in Burrata settings. ' +
  'From a shell use ~/.local/bin/burrata-cli (for example `burrata-cli tools`); do not run the AppImage as a CLI (it needs --appimage-extract-and-run).';

export function createServer(discoveryPath = defaultDiscoveryPath()) {
  const server = new Server({ name: 'burrata', version: VERSION }, {
    instructions: SERVER_INSTRUCTIONS,
    capabilities: { tools: { listChanged: true } },
  });
  const lifetime = new AbortController();
  let registry = unavailableRegistry('discovery_unavailable', 'PLAYER_NOT_RUNNING');
  let authorityVersion = 0;
  let pendingRefresh;
  let pollTimer;
  let reconnectDelay = FIRST_RECONNECT_POLL_MS;
  let registryObserved = false;

  function publish(next) {
    if (lifetime.signal.aborted) return;
    const changed = !isDeepStrictEqual(registry.listing, next.listing);
    if (!isDeepStrictEqual(registry.discovery, next.discovery)) authorityVersion++;
    registry = next;
    if (registryObserved && changed) void server.sendToolListChanged().catch(() => {});
  }

  function refresh(isPoll = false) {
    if (pendingRefresh) return pendingRefresh;
    if (lifetime.signal.aborted) return Promise.resolve(registry);
    clearTimeout(pollTimer);
    const previous = registry;
    pendingRefresh = discoverRegistry(discoveryPath, previous, lifetime.signal).then((next) => {
      // An in-flight app call may have revoked this observation before the GET returned.
      if (registry === previous) publish(next);
      registryObserved = true;
      return registry;
    }).finally(() => {
      pendingRefresh = undefined;
      if (lifetime.signal.aborted) return;
      const connected = registry.appConnection === 'connected';
      if (connected) reconnectDelay = FIRST_RECONNECT_POLL_MS;
      else if (isPoll) reconnectDelay = Math.min(reconnectDelay * 2, MAX_RECONNECT_POLL_MS);
      pollTimer = setTimeout(() => { void refresh(true); }, connected ? CONNECTED_POLL_MS : reconnectDelay);
      pollTimer.unref();
    });
    return pendingRefresh;
  }

  const bridgeStatusValidator = fromJsonSchema(DEFAULT_SCHEMA)['~standard'];
  server.setRequestHandler('tools/list', async () => {
    const observed = await refresh();
    // A listing is safe to recheck once if it joined a superseded refresh.
    const current = observed.errorCode === 'DISCOVERY_CHANGED' ? await refresh() : observed;
    return { tools: current.listing };
  });
  server.setRequestHandler('tools/call', async ({ params }) => {
    const { name, arguments: args = {} } = params;
    const project = (result) => server.projectCallToolResult(result);
    if (name === BRIDGE_STATUS.name) {
      if (bridgeStatusValidator.validate(args).issues) return project(appErrorResult('INVALID_ARGUMENTS'));
      return project(bridgeStatusResult((await refresh()).appConnection));
    }

    const verified = await refresh();
    if (verified.errorCode) return project(appErrorResult(verified.errorCode));
    if (!(await discoveryStillCurrent(discoveryPath, verified.discovery))) {
      if (registry === verified) publish(changedDiscovery());
      return project(appErrorResult('DISCOVERY_CHANGED'));
    }
    // Another request may have refreshed while the discovery read was in flight.
    const latest = registry;
    if (latest.errorCode) return project(appErrorResult(latest.errorCode));
    if (!isDeepStrictEqual(latest.discovery, verified.discovery)) return project(appErrorResult('DISCOVERY_CHANGED'));
    const tool = latest.tools.get(name);
    if (!tool) return project(appErrorResult('TOOL_UNAVAILABLE'));
    const parsed = tool.validator.validate(args);
    if (parsed.issues) return project(appErrorResult('INVALID_ARGUMENTS'));
    const authority = authorityVersion;
    let failure;
    const result = await callAppTool(name, parsed.value, latest.discovery, tool.timeoutMs, lifetime.signal, (disconnected) => {
      failure = disconnected;
    });
    if (!(await discoveryStillCurrent(discoveryPath, latest.discovery))) {
      if (authorityVersion === authority) publish(changedDiscovery());
      return project(appErrorResult('CALL_OUTCOME_UNKNOWN'));
    }
    if (authorityVersion !== authority) return project(appErrorResult('CALL_OUTCOME_UNKNOWN'));

    const stillListed = registry.tools.has(name);
    // An explicit 401 applies to this credential even after a concurrent
    // successful refresh. Older connectivity errors cannot replace newer observations.
    if (failure && (failure.appConnection === 'unauthorized' || registry === latest)) publish(failure);
    return project(stillListed ? result : appErrorResult('CALL_OUTCOME_UNKNOWN'));
  });
  server.onclose = () => {
    clearTimeout(pollTimer);
    lifetime.abort();
  };
  return server;
}

export async function main() {
  const discoveryPath = defaultDiscoveryPath();
  const handle = serveStdio(() => createServer(discoveryPath));
  process.once('SIGINT', () => { void handle.close(); });
  process.once('SIGTERM', () => { void handle.close(); });
}

if (process.argv[1] && basename(process.argv[1]) === 'server.js') {
  void main().catch(() => {
    console.error('Burrata MCP server could not start.');
    process.exitCode = 1;
  });
}
