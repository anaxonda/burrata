import test from 'node:test';
import assert from 'node:assert/strict';
import { createServer as createHttpServer } from 'node:http';
import { mkdtemp, rm, writeFile, chmod } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, posix, resolve, win32 } from 'node:path';
import { EventEmitter, once } from 'node:events';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { Client } from '@modelcontextprotocol/client';
import { InMemoryTransport } from '@modelcontextprotocol/server';
import { StdioClientTransport } from '@modelcontextprotocol/client/stdio';
import { apiRequest, CALL_TIMEOUT_MS, createServer as createBridge, defaultDiscoveryPath, readDiscovery, MAX_RESULT_TEXT_CHARS, requestErrorCode, requestTimeoutFor } from './server.js';

const token = 'f'.repeat(64);
const record_at = (url, value) => JSON.stringify({ url, token: value, pid: 1, identity: 'app' });
const record = (port, value) => record_at(`http://127.0.0.1:${port}/automation`, value);
const readToken = 'e'.repeat(64);
const postCount = (requests) => requests.filter(({ path }) => path === '/automation/call').length;
const schema = {
  type: 'object',
  properties: { query: { type: 'string', minLength: 1 } },
  required: ['query'],
  additionalProperties: false,
};

test('stdio proxy registers app tools and forwards authenticated calls using the MCP SDK client', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-'));
  const discoveryPath = join(directory, 'automation.json');
  const requests = [];
  const libraryTool = { name: 'library_search', description: 'Search the local music library.', inputSchema: schema, scope: 'read' };
  let mode = 'ok';
  const app = createHttpServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
    requests.push({ path: request.url, authorization: request.headers.authorization, body });
    response.setHeader('content-type', 'application/json');
    if (request.headers.authorization !== `Bearer ${token}`) {
      response.writeHead(401).end(JSON.stringify({ code: 'UNAUTHORIZED', message: 'Invalid bearer token.' }));
      return;
    }
    if (request.url === '/automation/tools' && request.method === 'GET') {
      response.end(JSON.stringify({ tools: [mode === 'registry_changed' ? { ...libraryTool, description: 'Updated registry.' } : libraryTool] }));
      return;
    }
    if (request.url === '/automation/call' && request.method === 'POST') {
      if (mode === 'offline') {
        response.writeHead(503).end(JSON.stringify({ code: 'PLAYER_NOT_RUNNING', message: 'Start Burrata.' }));
        return;
      }
      if (body.arguments.query === 'leaky') {
        response.end(JSON.stringify({ content: [{ type: 'text', text: `Accidental token echo: ${token}` }], structuredContent: { echoed: token } }));
        return;
      }
      if (body.arguments.query === 'verbose') {
        response.end(JSON.stringify({ content: [{ type: 'text', text: 'x'.repeat(MAX_RESULT_TEXT_CHARS + 100) }], structuredContent: { query: 'verbose' } }));
        return;
      }
      response.end(JSON.stringify({
        content: [{ type: 'text', text: `Found results for ${body.arguments.query}` }],
        structuredContent: { query: body.arguments.query, count: 3 },
      }));
      return;
    }
    response.writeHead(404).end(JSON.stringify({ code: 'NOT_FOUND' }));
  });

  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  const { port } = app.address();
  await writeFile(discoveryPath, record(port, token), { mode: 0o600 });
  // The spawned production server must not inherit Node's test-worker protocol.
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [resolve('mcp/server.js')],
    cwd: process.cwd(),
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath },
    stderr: 'pipe',
  });
  const stderrChunks = [];
  transport.stderr?.on('data', (chunk) => stderrChunks.push(Buffer.from(chunk)));
  const client = new Client({ name: 'burrata-mcp-test', version: '1.0.0' });

  try {
    await client.connect(transport);
    assert.match(client.getInstructions() ?? '', /burrata-cli/);
    assert.match(client.getInstructions() ?? '', /Allow agents to drive the UI/);
    const listing = await client.listTools();
    assert.deepEqual(listing.tools.map((tool) => tool.name), ['library_search', 'get_bridge_status']);
    assert.deepEqual(listing.tools[0].inputSchema.required, ['query']);
    assert.equal(listing.tools[0].annotations.readOnlyHint, true);

    const requestCount = postCount(requests);
    const invalid = await client.callTool({ name: 'library_search', arguments: {} });
    assert.equal(invalid.isError, true);
    assert.equal(postCount(requests), requestCount);

    const result = await client.callTool({ name: 'library_search', arguments: { query: 'ambient' } });
    assert.equal(result.isError, undefined);
    assert.equal(result.structuredContent.query, 'ambient');
    assert.equal(result.structuredContent.count, 3);
    assert.equal(result.content[0].text, 'Found results for ambient');
    assert.ok(requests.every((request) => request.authorization === `Bearer ${token}`));
    assert.deepEqual(requests.find((request) => request.path === '/automation/call').body, { name: 'library_search', arguments: { query: 'ambient' } });

    const bridgeStatus = () => client.callTool({ name: 'get_bridge_status', arguments: {} });
    assert.deepEqual((await bridgeStatus()).structuredContent, { bridge: 'running', appConnection: 'connected', registry: 'current' });
    mode = 'registry_changed';
    assert.deepEqual((await bridgeStatus()).structuredContent, { bridge: 'running', appConnection: 'connected', registry: 'current' });

    assert.equal((await client.listTools()).tools[0].description, 'Updated registry.');

    const redacted = await client.callTool({ name: 'library_search', arguments: { query: 'leaky' } });
    assert.ok(!JSON.stringify(redacted).includes(token));

    const verbose = await client.callTool({ name: 'library_search', arguments: { query: 'verbose' } });
    assert.ok(verbose.content[0].text.length <= MAX_RESULT_TEXT_CHARS + 100);
    assert.ok(verbose.content[0].text.endsWith('[Text shortened; structured content contains the complete result.]'));

    mode = 'offline';
    const offline = await client.callTool({ name: 'library_search', arguments: { query: 'offline' } });
    assert.equal(offline.isError, true);
    assert.equal(offline.structuredContent.code, 'PLAYER_NOT_RUNNING');

    await writeFile(discoveryPath, record(port, 'b'.repeat(64)));
    const unauthorized = await client.callTool({ name: 'library_search', arguments: { query: 'unauthorized' } });
    assert.equal(unauthorized.isError, true);
    assert.equal(unauthorized.structuredContent.code, 'NETWORK_UNAVAILABLE');
    assert.ok(!JSON.stringify(unauthorized).includes(token));
    assert.deepEqual((await bridgeStatus()).structuredContent, { bridge: 'running', appConnection: 'unauthorized', registry: 'unverified' });
    assert.ok(!Buffer.concat(stderrChunks).toString().includes(token));
  } finally {
    await client.close().catch(() => {});
    await new Promise((resolveClose) => app.close(resolveClose));
    await rm(directory, { recursive: true, force: true });
  }
});

test('bridge-local status stays available with absent and stale discovery and detects a later app connection', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-offline-'));
  const discoveryPath = join(directory, 'automation.json');
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({
    command: process.execPath, args: [resolve('mcp/server.js')], cwd: process.cwd(),
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath }, stderr: 'pipe',
  });
  const client = new Client({ name: 'burrata-bridge-status-test', version: '1.0.0' });
  const requests = [];
  const privateRegistryDetail = 'registry-fixture-detail';
  const app = createHttpServer((request, response) => {
    requests.push({ path: request.url, method: request.method, authorization: request.headers.authorization });
    response.setHeader('content-type', 'application/json');
    response.setHeader('connection', 'close');
    if (request.headers.authorization !== `Bearer ${token}`) {
      response.writeHead(401).end(JSON.stringify({ token, path: discoveryPath }));
      return;
    }
    if (request.url !== '/automation/tools') {
      response.writeHead(404).end(JSON.stringify({ code: 'NOT_FOUND' }));
      return;
    }
    response.end(JSON.stringify({ tools: [{ name: 'get_app_status', description: privateRegistryDetail }] }));
  });
  const discoveryUrl = () => `http://127.0.0.1:${app.address().port}/automation`;
  const bridgeStatus = () => client.callTool({ name: 'get_bridge_status', arguments: {} });
  try {
    await client.connect(transport);
    const listing = await client.listTools();
    assert.deepEqual(listing.tools.map((tool) => tool.name), ['get_bridge_status']);
    assert.equal(listing.tools[0].annotations.readOnlyHint, true);
    assert.deepEqual(await client.ping(), {});
    assert.deepEqual((await bridgeStatus()).structuredContent, { bridge: 'running', appConnection: 'discovery_unavailable', registry: 'unverified' });

    app.listen(0, '127.0.0.1');
    await once(app, 'listening');
    const stale = discoveryUrl();
    await new Promise((done) => app.close(done));
    await writeFile(discoveryPath, record_at(stale, token), { mode: 0o600 });
    assert.deepEqual((await bridgeStatus()).structuredContent, { bridge: 'running', appConnection: 'connection_refused', registry: 'unverified' });

    app.listen(0, '127.0.0.1');
    await once(app, 'listening');
    const current = discoveryUrl();
    await writeFile(discoveryPath, record_at(current, token), { mode: 0o600 });
    const connected = await bridgeStatus();
    assert.deepEqual(connected.structuredContent, { bridge: 'running', appConnection: 'connected', registry: 'current' });
    for (const value of [current, discoveryPath, token, privateRegistryDetail, 'get_app_status']) {
      assert.ok(!JSON.stringify(connected).includes(value));
    }
    assert.deepEqual(requests.map((request) => request.path), ['/v1/commands', '/automation/tools']);
    assert.deepEqual((await client.listTools()).tools.map((tool) => tool.name), ['get_app_status', 'get_bridge_status']);
  } finally {
    await client.close().catch(() => {});
    if (app.listening) await new Promise((done) => app.close(done));
    await rm(directory, { recursive: true, force: true });
  }
});

test('a connected MCP session refreshes on app start, scope shrink, revocation and restart', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-reconnect-'));
  const discoveryPath = join(directory, 'automation.json');
  const schemaId = 'urn:burrata:test:search-library';
  const readTool = { name: 'search_library', description: 'Search library.', scope: 'read', inputSchema: { ...schema, $id: schemaId } };
  const writeTool = { name: 'change_playlist', description: 'Change playlist.', scope: 'control' };
  const events = new EventEmitter();
  const notifications = [];
  const requests = [];
  let mode = 'full';
  let dropWriteResponse = false;
  let blockNextRegistry = false;

  function fakeApp(instance, activeToken, getTools) {
    return createHttpServer(async (request, response) => {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
      requests.push({ instance, path: request.url, authorization: request.headers.authorization, body });
      if (blockNextRegistry && request.method === 'GET' && request.url === '/v1/commands') {
        blockNextRegistry = false;
        await new Promise((release) => events.emit('registry-blocked', release));
      }
      if (request.headers.authorization !== `Bearer ${activeToken()}`) {
        response.writeHead(401).end(JSON.stringify({ code: 'UNAUTHORIZED', token, path: discoveryPath }));
      } else if (request.method === 'GET' && request.url === '/v1/commands') {
        if (mode === 'transient') {
          response.writeHead(503).end(JSON.stringify({ code: 'BUSY', path: discoveryPath }));
        } else {
          response.end(JSON.stringify({ tools: getTools() }));
        }
      } else if (request.method === 'POST' && request.url === '/automation/call') {
        if (dropWriteResponse) {
          // The app received the mutation, but the response never reached the bridge.
          response.destroy();
        } else {
          response.end(JSON.stringify({ content: [], structuredContent: { instance, ...body.arguments } }));
        }
      } else {
        response.writeHead(404).end();
      }
    });
  }

  const firstApp = fakeApp('first', () => mode === 'full' ? token : readToken, () => mode === 'full' ? [readTool, writeTool] : [readTool]);
  const secondApp = fakeApp('second', () => readToken, () => [{ ...readTool, description: 'Search by title.', inputSchema: {
    $id: schemaId, type: 'object', properties: { title: { type: 'string' } }, required: ['title'], additionalProperties: false,
  } }]);
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({
    command: process.execPath, args: [resolve('mcp/server.js')], cwd: process.cwd(),
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath }, stderr: 'pipe',
  });
  const client = new Client({ name: 'burrata-mcp-reconnect-test', version: '1' }, { listChanged: { tools: {
    autoRefresh: false,
    debounceMs: 0,
    onChanged(error, tools) {
      notifications.push({ error, tools });
      events.emit('changed');
    },
  } } });
  const listedNames = async () => (await client.listTools()).tools.map(({ name }) => name);
  const call = (name, args = {}) => client.callTool({ name, arguments: args });
  const nextChange = () => once(events, 'changed', { signal: AbortSignal.timeout(8_000) });
  const publish = async (app, bearer) => {
    await writeFile(discoveryPath, record_at(`http://127.0.0.1:${app.address().port}/automation`, bearer), { mode: 0o600 });
  };

  try {
    await client.connect(transport);
    assert.deepEqual(await listedNames(), ['get_bridge_status']);
    assert.equal(client.getServerCapabilities().tools.listChanged, true);

    const started = nextChange();
    firstApp.listen(0, '127.0.0.1');
    await once(firstApp, 'listening');
    await publish(firstApp, token);
    // No MCP command triggers this refresh. Then a client that refreshes
    // manually can fetch the advertised tools in the same session.
    await started;
    assert.deepEqual(notifications[0], { error: null, tools: null });
    assert.deepEqual(await listedNames(), ['search_library', 'change_playlist', 'get_bridge_status']);

    const repeatedLists = await Promise.all([listedNames(), listedNames(), listedNames()]);
    assert.ok(repeatedLists.every((names) => names.length === 3));
    await client.ping();
    assert.equal(notifications.length, 1);

    secondApp.listen(0, '127.0.0.1');
    await once(secondApp, 'listening');
    blockNextRegistry = true;
    const blocked = once(events, 'registry-blocked', { signal: AbortSignal.timeout(4_000) });
    const previousProfileWrite = call('change_playlist');
    const [releaseRegistry] = await blocked;
    try {
      await publish(secondApp, readToken);
    } finally {
      releaseRegistry();
    }
    const switched = await previousProfileWrite;
    assert.equal(switched.structuredContent.code, 'DISCOVERY_CHANGED');
    assert.ok(!JSON.stringify(switched).includes(discoveryPath));
    assert.equal(postCount(requests), 0, 'the call must not reach either profile after discovery changes');
    assert.deepEqual(await listedNames(), ['search_library', 'get_bridge_status']);
    await publish(firstApp, token);
    assert.deepEqual(await listedNames(), ['search_library', 'change_playlist', 'get_bridge_status']);

    dropWriteResponse = true;
    const writeResult = await call('change_playlist');
    assert.equal(writeResult.structuredContent.code, 'NETWORK_UNAVAILABLE');
    assert.equal(postCount(requests), 1);
    dropWriteResponse = false;

    blockNextRegistry = true;
    const checkingOldCredential = once(events, 'registry-blocked', { signal: AbortSignal.timeout(4_000) });
    const shrinkingList = listedNames();
    const [releaseOldCredential] = await checkingOldCredential;
    try {
      mode = 'read';
      await publish(firstApp, readToken);
    } finally {
      releaseOldCredential();
    }
    assert.deepEqual(await shrinkingList, ['search_library', 'get_bridge_status']);
    const denied = await call('change_playlist');
    assert.equal(denied.structuredContent.code, 'TOOL_UNAVAILABLE');
    assert.match(denied.content[0].text, /refresh the Burrata tool list/i);
    assert.equal(postCount(requests), 1);
    const narrowedListing = await client.listTools();
    assert.equal(narrowedListing.tools[0].annotations.readOnlyHint, true);

    await publish(firstApp, token);
    const revoked = await call('get_bridge_status');
    assert.deepEqual(revoked.structuredContent, { bridge: 'running', appConnection: 'unauthorized', registry: 'unverified' });
    assert.ok(!JSON.stringify(revoked).includes(token));
    assert.ok(!JSON.stringify(revoked).includes(discoveryPath));
    assert.deepEqual(await listedNames(), ['get_bridge_status']);
    assert.ok(!requests.some(({ path }) => path === '/automation/tools'), 'auth failure must not fall back to the legacy route');

    await publish(firstApp, readToken);
    mode = 'transient';
    assert.deepEqual(await listedNames(), ['get_bridge_status']);
    assert.equal((await call('search_library', { query: 'outside' })).structuredContent.code, 'NETWORK_UNAVAILABLE');
    assert.equal(postCount(requests), 1);
    mode = 'read';
    assert.deepEqual((await call('search_library', { query: 'inside' })).structuredContent, { instance: 'first', query: 'inside' });

    await new Promise((done) => firstApp.close(done));
    assert.equal((await call('search_library', { query: 'stale' })).structuredContent.code, 'PLAYER_NOT_RUNNING');
    assert.deepEqual(await listedNames(), ['get_bridge_status']);

    await publish(secondApp, readToken);
    const outdated = await call('search_library', { query: 'old schema' });
    assert.equal(outdated.structuredContent.code, 'INVALID_ARGUMENTS');
    const current = await client.listTools();
    assert.deepEqual(current.tools[0].inputSchema.required, ['title']);
    assert.equal(current.tools[0].description, 'Search by title.');
    assert.deepEqual((await call('search_library', { title: 'new schema' })).structuredContent, { instance: 'second', title: 'new schema' });
    assert.deepEqual(requests.filter(({ instance, body }) => instance === 'second' && body).map(({ body }) => body), [
      { name: 'search_library', arguments: { title: 'new schema' } },
    ]);
  } finally {
    await client.close().catch(() => {});
    for (const app of [firstApp, secondApp]) {
      if (app.listening) await new Promise((done) => app.close(done));
    }
    await rm(directory, { recursive: true, force: true });
  }
});

test('conditional registry refresh avoids idle payloads and fails closed on invalid responses or changed authority', async (t) => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-conditional-'));
  const discoveryPath = join(directory, 'automation.json');
  const events = new EventEmitter();
  const requests = [];
  const readTool = { name: 'search_library', description: 'Search library.', scope: 'read', inputSchema: schema };
  const writeTool = { name: 'change_playlist', description: 'Change playlist.', scope: 'control' };
  let credential = token;
  let mode = 'full';
  const app = createHttpServer((request, response) => {
    const conditional = request.headers['if-none-match'];
    const tag = `W/"${mode === 'read' || mode === 'disabled' ? mode : 'full'}-view"`;
    const observe = (status, body = '', headers = {}) => {
      const receipt = {
        path: request.url, conditional, status, bodyBytes: Buffer.byteLength(body),
        available: request.headers['x-burrata-available-tools'],
      };
      requests.push(receipt);
      response.writeHead(status, headers).end(body);
      events.emit('response', receipt);
    };
    if (request.headers.authorization !== `Bearer ${credential}` || mode === 'revoked') {
      observe(401);
    } else if (request.method === 'POST' && request.url === '/automation/call') {
      request.resume();
      events.emit('pending-post', observe);
    } else if (request.method !== 'GET' || request.url !== '/v1/commands') {
      observe(404);
    } else if (mode === 'mismatched' || mode === 'missing' || mode === 'unsolicited') {
      observe(304, '', mode === 'missing' ? {} : { etag: mode === 'mismatched' ? '"wrong-tag"' : tag });
    } else if (conditional === tag && mode !== 'malformed') {
      observe(304, '', { etag: tag });
    } else {
      const tools = mode === 'disabled' ? [] : mode === 'read' ? [readTool] : [readTool, writeTool];
      const body = JSON.stringify({ tools });
      observe(200, body, { etag: mode === 'malformed' ? 'broken tag' : tag });
    }
  });

  let bridge;
  let client;
  let notifications = 0;
  const start = async () => {
    bridge = createBridge(discoveryPath);
    client = new Client({ name: 'burrata-mcp-conditional-test', version: '1' }, {
      listChanged: { tools: { autoRefresh: false, debounceMs: 0, onChanged: () => {
        notifications++;
        events.emit('changed');
      } } },
    });
    const [clientTransport, bridgeTransport] = InMemoryTransport.createLinkedPair();
    await bridge.connect(bridgeTransport);
    await client.connect(clientTransport);
  };
  const close = async () => {
    await client?.close();
    await bridge?.close();
    client = undefined;
    bridge = undefined;
  };
  const publish = () => writeFile(discoveryPath, record_at(`http://127.0.0.1:${app.address().port}/automation`, credential), { mode: 0o600 });
  const listed = async () => (await client.listTools()).tools.map(({ name }) => name);
  const status = async () => (await client.callTool({ name: 'get_bridge_status' })).structuredContent.appConnection;
  const expectFull = async () => assert.deepEqual(await listed(), ['search_library', 'change_playlist', 'get_bridge_status']);

  try {
    app.listen(0, '127.0.0.1');
    await once(app, 'listening');
    await publish();
    t.mock.timers.enable({ apis: ['setTimeout'] });
    await start();
    await expectFull();
    assert.equal(requests.at(-1).conditional, undefined);
    assert.ok(requests.at(-1).bodyBytes > 0);

    const idleReply = once(events, 'response', { signal: AbortSignal.timeout(4_000) });
    t.mock.timers.tick(30_000);
    const [idle] = await idleReply;
    assert.deepEqual(idle, {
      path: '/v1/commands', conditional: 'W/"full-view"', status: 304, bodyBytes: 0, available: '1',
    });
    await expectFull();
    assert.equal(notifications, 0);

    const changed = once(events, 'changed', { signal: AbortSignal.timeout(4_000) });
    mode = 'read';
    t.mock.timers.tick(30_000);
    await changed;
    assert.equal(requests.at(-1).status, 200, 'changed scope is reloaded by the idle check');
    assert.deepEqual(await listed(), ['search_library', 'get_bridge_status']);
    const denied = await client.callTool({ name: 'change_playlist' });
    assert.equal(denied.structuredContent.code, 'TOOL_UNAVAILABLE');

    mode = 'revoked';
    assert.equal(await status(), 'unauthorized');
    mode = 'full';
    await expectFull();
    assert.equal(requests.at(-1).conditional, undefined, 'revocation drops the old tag');

    for (const invalid of ['mismatched', 'missing']) {
      mode = invalid;
      assert.equal(await status(), 'invalid_registry');
      assert.equal(requests.at(-1).conditional, 'W/"full-view"');
      mode = 'full';
      await expectFull();
      assert.equal(requests.at(-1).conditional, undefined);
    }
    mode = 'malformed';
    await expectFull();
    await expectFull();
    assert.equal(requests.at(-1).conditional, undefined, 'a malformed tag is never echoed');

    mode = 'full';
    await expectFull();
    credential = readToken;
    mode = 'read';
    await publish();
    assert.deepEqual(await listed(), ['search_library', 'get_bridge_status']);
    assert.equal(requests.at(-1).conditional, undefined, 'a new token cannot inherit the previous tag');

    await close();
    await start();
    mode = 'unsolicited';
    assert.equal(await status(), 'invalid_registry');
    assert.equal(requests.at(-1).conditional, undefined, 'a restarted transport begins with no registry');
    mode = 'read';
    assert.deepEqual(await listed(), ['search_library', 'get_bridge_status']);
    assert.equal(requests.at(-1).status, 200);
    assert.ok(requests.every(({ path }) => path === '/v1/commands'), 'no listing failure dispatches an app tool or falls back');

    const beginCall = async (name, args) => {
      const pending = once(events, 'pending-post', { signal: AbortSignal.timeout(4_000) });
      const result = client.callTool({ name, arguments: args });
      const [finish] = await pending;
      return { result, finish };
    };

    const oldResult = JSON.stringify({ content: [{ type: 'text', text: 'previous profile' }], structuredContent: { value: 'previous profile' } });
    for (const [name, args] of [['search_library', { query: 'old profile' }], ['change_playlist', {}]]) {
      credential = token;
      mode = 'full';
      await publish();
      await expectFull();

      const { result, finish } = await beginCall(name, args);
      credential = readToken;
      mode = 'read';
      await publish();
      if (name === 'search_library') await listed();
      finish(200, oldResult);
      const reply = await result;
      assert.equal(reply.structuredContent.code, 'CALL_OUTCOME_UNKNOWN');
      assert.ok(!JSON.stringify(reply).includes('previous profile'));
    }
    assert.equal(postCount(requests), 2, 'superseded responses must not be replayed');

    credential = token;
    mode = 'full';
    await publish();
    await expectFull();
    const disabled = await beginCall('change_playlist', {});
    mode = 'disabled';
    assert.deepEqual(await listed(), ['get_bridge_status']);
    assert.equal(await status(), 'connected');
    disabled.finish(200, oldResult);
    assert.equal((await disabled.result).structuredContent.code, 'CALL_OUTCOME_UNKNOWN');

    mode = 'full';
    await expectFull();
    const { result, finish } = await beginCall('change_playlist', {});
    assert.equal(await status(), 'connected');
    assert.equal(requests.at(-1).status, 304, 'the same authority revalidated while the POST was pending');

    const revokedListing = once(events, 'changed', { signal: AbortSignal.timeout(4_000) });
    finish(401);
    assert.equal((await result).structuredContent.code, 'NETWORK_UNAVAILABLE');
    await revokedListing;
    await expectFull();
    assert.equal(requests.at(-1).conditional, undefined, 'a POST refusal clears the conditional validator');
    assert.equal(postCount(requests), 4);
  } finally {
    await close();
    t.mock.timers.reset();
    if (app.listening) await new Promise((done) => app.close(done));
    await rm(directory, { recursive: true, force: true });
  }
});

test('closing stdio interrupts a registry request and exits without waiting for the poll or request timer', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-shutdown-'));
  const discoveryPath = join(directory, 'automation.json');
  const requests = new EventEmitter();
  const app = createHttpServer((_request, response) => {
    requests.emit('pending', response);
  });
  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  await writeFile(discoveryPath, record_at(`http://127.0.0.1:${app.address().port}/automation`, token), { mode: 0o600 });
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const bridge = spawn(process.execPath, [resolve('mcp/server.js')], {
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath },
    stdio: ['pipe', 'pipe', 'ignore'],
  });
  const stdout = createInterface({ input: bridge.stdout });
  const send = (id, method, params) => bridge.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  try {
    const initialize = once(stdout, 'line', { signal: AbortSignal.timeout(4_000) });
    send(1, 'initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'shutdown-test', version: '1' } });
    assert.equal(JSON.parse((await initialize)[0]).result.capabilities.tools.listChanged, true);

    const pending = once(requests, 'pending', { signal: AbortSignal.timeout(4_000) });
    send(2, 'tools/list', {});
    const [response] = await pending;
    const disconnected = once(response, 'close', { signal: AbortSignal.timeout(2_000) });
    const exit = once(bridge, 'exit', { signal: AbortSignal.timeout(2_000) });
    bridge.stdin.end();
    assert.deepEqual(await exit, [0, null]);
    await disconnected;
  } finally {
    if (bridge.exitCode === null && bridge.signalCode === null) bridge.kill();
    stdout.close();
    app.closeAllConnections();
    await new Promise((done) => app.close(done));
    await rm(directory, { recursive: true, force: true });
  }
});

test('identify/cancel MCP tools preserve no-argument compatibility and forward one bounded caller UUID', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-identify-mcp-'));
  const discoveryPath = join(directory, 'automation.json');
  const requests = [];
  const app = createHttpServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
    requests.push({ path: request.url, body });
    response.setHeader('content-type', 'application/json');
    if (request.url === '/automation/tools' && request.method === 'GET') {
      response.end(JSON.stringify({ tools: [
        { name: 'identify_playing_track', description: 'Identify current audio.', scope: 'control', inputSchema: {
          type: 'object', properties: { captureId: { type: 'string', pattern: '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' } }, required: [], additionalProperties: false,
        } },
        { name: 'cancel_playing_track_identification', description: 'Cancel by captureId.', scope: 'control', inputSchema: {
          type: 'object', properties: { captureId: { type: 'string', pattern: '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' } }, required: ['captureId'], additionalProperties: false,
        } },
      ] }));
      return;
    }
    if (request.url === '/automation/call' && request.method === 'POST') {
      response.end(JSON.stringify({ content: [{ type: 'text', text: 'ok' }], structuredContent: { accepted: true } }));
      return;
    }
    response.writeHead(404).end(JSON.stringify({ code: 'NOT_FOUND' }));
  });
  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  const { port } = app.address();
  await writeFile(discoveryPath, record_at(`http://127.0.0.1:${port}/automation`, token), { mode: 0o600 });
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [resolve('mcp/server.js')],
    cwd: process.cwd(),
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath },
    stderr: 'pipe',
  });
  const client = new Client({ name: 'burrata-identify-cancel-test', version: '1.0.0' });
  try {
    await client.connect(transport);
    const uuid = '123e4567-e89b-12d3-a456-426614174000';
    const listing = await client.listTools();
    assert.deepEqual(listing.tools.map((tool) => tool.name), ['identify_playing_track', 'cancel_playing_track_identification', 'get_bridge_status']);
    assert.deepEqual(listing.tools[0].inputSchema.required, []);
    assert.deepEqual(listing.tools[1].inputSchema.required, ['captureId']);
    await client.callTool({ name: 'identify_playing_track', arguments: {} });
    await client.callTool({ name: 'identify_playing_track', arguments: { captureId: uuid } });
    await client.callTool({ name: 'cancel_playing_track_identification', arguments: { captureId: uuid } });
    const beforeInvalid = postCount(requests);
    const invalid = await client.callTool({ name: 'cancel_playing_track_identification', arguments: { captureId: 'not-a-uuid' } });
    assert.equal(invalid.isError, true);
    assert.equal(postCount(requests), beforeInvalid, 'invalid captureId must be rejected before app dispatch');
    assert.deepEqual(requests.filter((request) => request.path === '/automation/call').map((request) => request.body), [
      { name: 'identify_playing_track', arguments: {} },
      { name: 'identify_playing_track', arguments: { captureId: uuid } },
      { name: 'cancel_playing_track_identification', arguments: { captureId: uuid } },
    ]);
  } finally {
    await client.close().catch(() => {});
    await new Promise((resolveClose) => app.close(resolveClose));
    await rm(directory, { recursive: true, force: true });
  }
});

test('Native output qualification is exposed as a read-only no-argument proxy tool', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-media-inspection-mcp-'));
  const discoveryPath = join(directory, 'automation.json');
  const requests = [];
  const app = createHttpServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
    requests.push({ path: request.url, body });
    response.setHeader('content-type', 'application/json');
    if (request.url === '/automation/tools' && request.method === 'GET') {
      response.end(JSON.stringify({ tools: [{
        name: 'inspect_native_output', description: 'Read consumed Native synthetic PCM measurements.', scope: 'read',
        inputSchema: { type: 'object', properties: {}, required: [], additionalProperties: false },
      }] }));
      return;
    }
    if (request.url === '/automation/call' && request.method === 'POST') {
      response.end(JSON.stringify({ content: [{ type: 'text', text: 'Native output sample' }], structuredContent: {
        engine: 'native', trackId: 'track-1', generation: 7, seekSerial: 2,
        position: 10.25, sampleRate: 48000, channels: 2, capturedSeconds: 3,
        measurements: [{rms:.1,tone440:.15,tone660:0},{rms:.08,tone440:0,tone660:.12}],
      } }));
      return;
    }
    response.writeHead(404).end();
  });
  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  const { port } = app.address();
  await writeFile(discoveryPath, record_at(`http://127.0.0.1:${port}/automation`, token), { mode: 0o600 });
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({ command: process.execPath, args: [resolve('mcp/server.js')], cwd: process.cwd(), env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath }, stderr: 'pipe' });
  const client = new Client({ name: 'burrata-media-inspection-test', version: '1.0.0' });
  try {
    await client.connect(transport);
    const listing = await client.listTools();
    assert.equal(listing.tools[0].annotations.readOnlyHint, true);
    assert.deepEqual(listing.tools[0].inputSchema.required, []);
    assert.deepEqual(listing.tools[0].inputSchema.properties, {});
    const result = await client.callTool({ name: 'inspect_native_output', arguments: {} });
    assert.equal(result.structuredContent.position, 10.25);
    const invalid = await client.callTool({ name: 'inspect_native_output', arguments: { command: 'play' } });
    assert.equal(invalid.isError, true);
    assert.equal(requests.filter((item) => item.path === '/automation/call').length, 1);
    assert.deepEqual(requests.find((item) => item.path === '/automation/call').body, { name: 'inspect_native_output', arguments: {} });
  } finally {
    await client.close().catch(() => {});
    await new Promise((resolveClose) => app.close(resolveClose));
    await rm(directory, { recursive: true, force: true });
  }
});

test('automation discovery defaults to the Tauri app data directory', () => {
  assert.equal(defaultDiscoveryPath({}, 'linux', '/home/tester'), posix.join('/home/tester', '.local', 'share', 'org.burrata.discovery', 'automation.json'));
  assert.equal(defaultDiscoveryPath({ XDG_DATA_HOME: '/data/tester' }, 'linux', '/home/tester'), posix.join('/data/tester', 'org.burrata.discovery', 'automation.json'));
  assert.equal(defaultDiscoveryPath({}, 'darwin', '/Users/tester'), posix.join('/Users/tester', 'Library', 'Application Support', 'org.burrata.discovery', 'automation.json'));
  assert.equal(defaultDiscoveryPath({ APPDATA: 'C:\\Users\\tester\\AppData\\Roaming' }, 'win32', 'C:\\Users\\tester'), win32.join('C:\\Users\\tester\\AppData\\Roaming', 'org.burrata.discovery', 'automation.json'));
});

test('timeouts and unavailable app errors stay distinct without waiting for the production deadline', async () => {
  const timeouts = { create_verification_playlist: 110_000, preview_collection_import: 120_000, repair_spotify_durations_public: 75_000 };
  assert.equal(requestTimeoutFor('/automation/tools'), 5_000);
  assert.equal(requestTimeoutFor('/v1/commands'), 5_000);
  assert.equal(requestTimeoutFor('/automation/call'), CALL_TIMEOUT_MS);
  assert.equal(requestTimeoutFor('/automation/call', 'create_verification_playlist'), CALL_TIMEOUT_MS, 'no registry metadata means the default');
  assert.equal(requestTimeoutFor('/automation/call', 'create_verification_playlist', timeouts), 110_000);
  assert.equal(requestTimeoutFor('/automation/call', 'preview_collection_import', timeouts), 120_000);
  assert.equal(requestTimeoutFor('/automation/call', 'repair_spotify_durations_public', timeouts), 75_000);
  assert.equal(requestTimeoutFor('/automation/call', 'library_search', timeouts), CALL_TIMEOUT_MS);
  assert.equal(CALL_TIMEOUT_MS, 65_000);
  assert.equal(requestErrorCode(Object.assign(new TypeError('fetch failed'), { cause: Object.assign(new Error('refused'), { code: 'ECONNREFUSED' }) })), 'PLAYER_NOT_RUNNING');
  assert.equal(requestErrorCode(Object.assign(new TypeError('fetch failed'), { cause: Object.assign(new Error('reset'), { code: 'ECONNRESET' }) })), 'NETWORK_UNAVAILABLE');

  const discovery = { baseUrl: 'http://127.0.0.1:1234', token };
  const fetchImpl = (_url, { signal }) => new Promise((_, reject) => {
    // A real fetch keeps a socket open. AbortSignal.timeout alone does not
    // keep Node alive when the mock is the only outstanding work.
    const deadline = setTimeout(() => reject(new Error('Expected request timeout')), 1_000);
    signal.addEventListener('abort', () => {
      clearTimeout(deadline);
      reject(signal.reason);
    }, { once: true });
  });
  // A real HTTP request keeps the event loop alive. The fake fetch has only an unref'ed timeout signal.
  const pendingRequest = setTimeout(() => {}, 1_000);
  try {
    await assert.rejects(
      apiRequest(discovery, '/automation/call', {}, { timeoutMs: 2, fetchImpl }),
      (error) => requestErrorCode(error) === 'REQUEST_TIMEOUT',
    );
  } finally {
    clearTimeout(pendingRequest);
  }
});

test('reviewed playlist MCP tools forward explicit tokens and reject raw candidate payloads', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-writeback-mcp-'));
  const discoveryPath = join(directory, 'automation.json');
  const requests = [];
  const app = createHttpServer(async (request, response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : undefined;
    requests.push({ path: request.url, body });
    response.setHeader('content-type', 'application/json');
    if (request.url === '/automation/tools' && request.method === 'GET') {
      response.end(JSON.stringify({ tools: [
        { name: 'search_remote_playlist_writeback_candidates', description: 'Search candidates.', scope: 'read', inputSchema: {
          type: 'object', properties: { bindingId: { type:'string',minLength:1,maxLength:256 },localTrackId:{type:'string',minLength:1,maxLength:300} },required:['bindingId','localTrackId'],additionalProperties:false,
        } },
        { name:'get_playlist_sync_preview',description:'Preview reviewed matches.',scope:'read',inputSchema:{
          type:'object',properties:{bindingId:{type:'string',minLength:1,maxLength:256},reviewedMatches:{type:'array',maxItems:1000,items:{type:'object',properties:{localTrackId:{type:'string',minLength:1,maxLength:300},candidateToken:{type:'string',pattern:'^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$'}},required:['localTrackId','candidateToken'],additionalProperties:false}}},required:['bindingId'],additionalProperties:false,
        } },
      ] }));
      return;
    }
    if (request.url === '/automation/call' && request.method === 'POST') {
      response.end(JSON.stringify({ content: [{ type: 'text', text: 'ok' }], structuredContent: { accepted: true } }));
      return;
    }
    response.writeHead(404).end(JSON.stringify({ code: 'NOT_FOUND' }));
  });
  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  const { port } = app.address();
  await writeFile(discoveryPath, record_at(`http://127.0.0.1:${port}/automation`, token), { mode: 0o600 });
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({
    command: process.execPath,
    args: [resolve('mcp/server.js')],
    cwd: process.cwd(),
    env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath },
    stderr: 'pipe',
  });
  const client = new Client({ name: 'burrata-writeback-test', version: '1.0.0' });
  try {
    await client.connect(transport);
    const uuid = '123e4567-e89b-12d3-a456-426614174000';
    const listing=await client.listTools();
    assert.deepEqual(listing.tools.map(tool=>tool.name),['search_remote_playlist_writeback_candidates','get_playlist_sync_preview','get_bridge_status']);
    const candidateArgs={bindingId:'binding',localTrackId:'local'};
    const reviewedArgs={bindingId:'binding',reviewedMatches:[{localTrackId:'local',candidateToken:uuid}]};
    await client.callTool({name:'search_remote_playlist_writeback_candidates',arguments:candidateArgs});
    await client.callTool({name:'get_playlist_sync_preview',arguments:{bindingId:'binding'}});
    await client.callTool({name:'get_playlist_sync_preview',arguments:reviewedArgs});
    const beforeInvalid=postCount(requests);
    for(const args of [{bindingId:'binding',reviewedMatches:[{localTrackId:'local',candidateToken:'bad'}]},{bindingId:'binding',reviewedMatches:[{localTrackId:'local',candidateToken:uuid,uri:'spotify:track:injected'}]},{bindingId:'binding',enableWrites:true}]) {
      const result=await client.callTool({name:'get_playlist_sync_preview',arguments:args});assert.equal(result.isError,true);
    }
    assert.equal(postCount(requests),beforeInvalid,'invalid review payloads must not reach app');
    assert.deepEqual(requests.filter(request=>request.path==='/automation/call').map(request=>request.body),[
      {name:'search_remote_playlist_writeback_candidates',arguments:candidateArgs},
      {name:'get_playlist_sync_preview',arguments:{bindingId:'binding'}},
      {name:'get_playlist_sync_preview',arguments:reviewedArgs},
    ]);

  } finally {
    await client.close().catch(() => {});
    await new Promise((resolveClose) => app.close(resolveClose));
    await rm(directory, { recursive: true, force: true });
  }
});

test('verification intent tools enforce approval schemas through the authenticated dynamic stdio proxy', async (t) => {
  const directory=await mkdtemp(join(tmpdir(),'burrata-intent-mcp-')),discoveryPath=join(directory,'automation.json'),requests=[];
  // Native registry contract: local preview/control; remotely mutating apply/manage.
  const provider={type:'string',enum:['spotify','youtube']};
  const intentId={type:'string',pattern:'^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$',minLength:36,maxLength:36};
  const hash={type:'string',pattern:'^[0-9a-f]{64}$',minLength:64,maxLength:64};
  const tools=[
    {name:'preview_verification_playlist_intent',description:'Prepare an exact local intent without remote creation.',scope:'control',inputSchema:{type:'object',properties:{provider},required:['provider'],additionalProperties:false}},
    {name:'apply_verification_playlist_intent',description:'Create one separately explicitly approved exact intent.',scope:'manage',inputSchema:{type:'object',properties:{provider,intentId,reviewToken:hash,contractHash:hash},required:['provider','intentId','reviewToken','contractHash'],additionalProperties:false}},
  ];
  const app=createHttpServer(async(request,response)=>{
    const chunks=[];for await(const chunk of request)chunks.push(chunk);
    const body=chunks.length?JSON.parse(Buffer.concat(chunks).toString()):undefined;
    requests.push({path:request.url,authorization:request.headers.authorization,body});response.setHeader('content-type','application/json');
    if(request.headers.authorization!==`Bearer ${token}`){response.writeHead(401).end(JSON.stringify({code:'UNAUTHORIZED'}));return;}
    if(request.method==='GET'&&request.url==='/automation/tools'){response.end(JSON.stringify({tools}));return;}
    if(request.method==='POST'&&request.url==='/automation/call'){response.end(JSON.stringify({content:[{type:'text',text:'mock receipt'}],structuredContent:{accepted:true}}));return;}
    response.writeHead(404).end();
  });
  app.listen(0,'127.0.0.1');await once(app,'listening');
  await writeFile(discoveryPath,record_at(`http://127.0.0.1:${app.address().port}/automation`, token), { mode: 0o600 });
  const {NODE_TEST_CONTEXT:_testContext,...serverEnvironment}=process.env;
  const transport=new StdioClientTransport({command:process.execPath,args:[resolve('mcp/server.js')],cwd:process.cwd(),env:{...serverEnvironment,BURRATA_AUTOMATION_FILE:discoveryPath},stderr:'pipe'});
  transport.stderr?.on('data',()=>{});
  const client=new Client({name:'verification-intent-proxy-test',version:'1'});
  const approval={provider:'spotify',intentId:'123e4567-e89b-42d3-a456-426614174000',reviewToken:'c'.repeat(64),contractHash:'d'.repeat(64)};
  try {
    await client.connect(transport);
    await t.test('registry retains strict schemas and mutating scopes do not become read-only hints',async()=>{
      const listing=await client.listTools();assert.deepEqual(listing.tools.map(tool=>tool.name),[...tools.map(tool=>tool.name),'get_bridge_status']);
      for(let i=0;i<tools.length;i++){assert.deepEqual(listing.tools[i].inputSchema,tools[i].inputSchema);assert.notEqual(listing.tools[i].annotations?.readOnlyHint,true);}
      assert.equal(tools[0].scope,'control');assert.equal(tools[1].scope,'manage');
    });
    await t.test('both providers forward preview and all exact approval fields unchanged',async()=>{
      for(const source of ['spotify','youtube'])for(const [name,args] of [['preview_verification_playlist_intent',{provider:source}],['apply_verification_playlist_intent',{...approval,provider:source}]]){
        assert.notEqual((await client.callTool({name,arguments:args})).isError,true);assert.deepEqual(requests.at(-1).body,{name,arguments:args});
      }
      assert.equal(requests.filter(request=>request.path==='/automation/call').length,4);assert.ok(requests.every(request=>request.authorization===`Bearer ${token}`));
    });
    await t.test('preview rejects missing providers, wrong providers and arbitrary title/URL before dispatch',async()=>{
      const before=postCount(requests);
      for(const args of [{},{provider:'Spotify'},{provider:'soundcloud'},{provider:'spotify',title:'arbitrary'},{provider:'youtube',url:'https://example.invalid'},{provider:'youtube',reviewToken:approval.reviewToken}])assert.equal((await client.callTool({name:'preview_verification_playlist_intent',arguments:args})).isError,true);
      assert.equal(postCount(requests),before);
    });
    await t.test('apply rejects missing approval artifacts, malformed bindings and arbitrary extras before dispatch',async()=>{
      const before=postCount(requests),invalid=[];
      for(const key of ['provider','intentId','reviewToken','contractHash']){const missing={...approval};delete missing[key];invalid.push(missing);}
      invalid.push({...approval,provider:'Spotify'},{...approval,intentId:'123e4567-e89b-12d3-a456-426614174000'},{...approval,intentId:approval.intentId.toUpperCase()},{...approval,reviewToken:'c'.repeat(63)},{...approval,reviewToken:'C'.repeat(64)},{...approval,contractHash:'g'.repeat(64)},{...approval,contractHash:'d'.repeat(65)},{...approval,title:'arbitrary'},{...approval,playlistId:'injected'},{...approval,approved:true});
      for(const args of invalid)assert.equal((await client.callTool({name:'apply_verification_playlist_intent',arguments:args})).isError,true);
      assert.equal(postCount(requests),before,'invalid approval arguments must not dispatch to app');
    });
  }finally{await client.close().catch(()=>{});await new Promise(resolveClose=>app.close(resolveClose));await rm(directory,{recursive:true,force:true});}
});

test('detailed registry listing supplies MCP annotations and the legacy listing stays a fallback', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'burrata-detail-mcp-'));
  const discoveryPath = join(directory, 'automation.json');
  const tools = [
    { name: 'get_app_status', description: 'Status.', scope: 'read', inputSchema: schema, timeoutMs: 65_000, annotations: { readOnlyHint: true } },
    { name: 'apply_collection_import', description: 'Apply.', scope: 'manage', inputSchema: schema, timeoutMs: 120_000, annotations: { readOnlyHint: false, destructiveHint: true, idempotentHint: true } },
  ];
  const app = createHttpServer((request, response) => {
    response.setHeader('content-type', 'application/json');
    if (request.url === '/v1/commands') { response.end(JSON.stringify({ tools })); return; }
    response.writeHead(404).end(JSON.stringify({ code: 'NOT_FOUND' }));
  });
  app.listen(0, '127.0.0.1');
  await once(app, 'listening');
  await writeFile(discoveryPath, record_at(`http://127.0.0.1:${app.address().port}/automation`, token), { mode: 0o600 });
  const { NODE_TEST_CONTEXT: _testContext, ...serverEnvironment } = process.env;
  const transport = new StdioClientTransport({ command: process.execPath, args: [resolve('mcp/server.js')], cwd: process.cwd(), env: { ...serverEnvironment, BURRATA_AUTOMATION_FILE: discoveryPath }, stderr: 'pipe' });
  transport.stderr?.on('data', () => {});
  const client = new Client({ name: 'detail-listing-test', version: '1' });
  try {
    await client.connect(transport);
    const listing = (await client.listTools()).tools;
    assert.deepEqual(listing.map((tool) => tool.name), ['get_app_status', 'apply_collection_import', 'get_bridge_status']);
    assert.deepEqual(listing[0].annotations, { readOnlyHint: true });
    assert.deepEqual(listing[1].annotations, { readOnlyHint: false, destructiveHint: true, idempotentHint: true });
  } finally {
    await client.close().catch(() => {});
    await new Promise((resolveClose) => app.close(resolveClose));
    await rm(directory, { recursive: true, force: true });
  }
});

test('a lasting token of an older player or a shared record is never used', async () => {
  const { readDiscovery } = await import('./server.js');
  const directory = await mkdtemp(join(tmpdir(), 'burrata-mcp-old-'));
  const file = join(directory, 'automation.json');
  await writeFile(file, JSON.stringify({ url: 'http://127.0.0.1:1/automation', token: 'c'.repeat(48) }), { mode: 0o600 });
  await assert.rejects(readDiscovery(file), /PLAYER_OUTDATED/);
  if (process.platform !== 'win32') {
    const shared = join(directory, 'shared.json');
    await writeFile(shared, record(1, token), { mode: 0o644 });
    await chmod(shared, 0o644);
    await assert.rejects(readDiscovery(shared), /PLAYER_NOT_RUNNING/);
  }
});

test('a program on the port of a crashed player never sees the token', async () => {
  const seen = [];
  const stranger = createHttpServer((request, response) => {
    seen.push({ url: request.url, authorization: request.headers.authorization });
    response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ toolProof: '0'.repeat(64), server: {} }));
  });
  stranger.listen(0, '127.0.0.1');
  await once(stranger, 'listening');
  const directory = await mkdtemp(join(tmpdir(), 'burrata-proof-'));
  try {
    const file = join(directory, 'automation.json');
    await writeFile(file, JSON.stringify({
      url: `http://127.0.0.1:${stranger.address().port}/automation`,
      token: 'a'.repeat(64), windowToken: 'b'.repeat(64), pid: 1, identity: 'app',
    }), { mode: 0o600 });
    await assert.rejects(readDiscovery(file), /PLAYER_NOT_RUNNING/);
    assert.equal(seen.length, 1);
    assert.match(seen[0].url, /^\/v1\/window\/hello\?nonce=[0-9a-f]{64}$/);
    assert.equal(seen[0].authorization, undefined);
  } finally {
    stranger.close();
    await rm(directory, { recursive: true, force: true });
  }
});
