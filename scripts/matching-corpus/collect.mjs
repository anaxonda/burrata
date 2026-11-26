#!/usr/bin/env node
// Live matching corpus collector.
//
// Drives the running Burrata app through its MCP bridge (volume 0), samples
// tracks from many genres and UI entry points, plays each one cold and then
// warm, and records the outcome, the chosen candidate, a trimmed diagnostics
// verdict and, for every track, the top search candidates with their shared
// matching assessment. Output: a scratch file (see --help) unless --out names
// a path; it never writes into docs/fixtures unless --out says so.
//
// usage: node scripts/matching-corpus/collect.mjs --help
//
// Read-only with respect to user data: it never downloads, saves, imports,
// edits metadata, creates playlists or changes settings. It only plays audio
// (volume 0), pauses, and reads.
import { createRequire } from 'node:module';
import { randomUUID, createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..');
const today = new Date().toISOString().slice(0, 10);
const DEFAULT_SECTIONS = 'explicit,history,musicbrainz,search,library,playlists,spotifyAlbums,releaseTracks';
const SCRATCH_DIR = path.join(os.tmpdir(), 'burrata-matching-corpus');
const USAGE = `Live matching corpus collector (drives the running app at volume 0).

usage: node scripts/matching-corpus/collect.mjs [options]

options:
  --out PATH         raw output file (default: ${path.join(SCRATCH_DIR, `raw-${today}.json`)}).
                     The plan is written next to it as <name>.plan.json.
                     Fixtures in docs/fixtures/matching-corpus are only written
                     when PATH points there explicitly.
  --plan PATH        replay a fixed plan instead of sampling (resumable)
  --plan-only        only sample tracks and write the plan; play nothing
  --limit N          stop after N tracks
  --only TAGS        comma-separated seed tags to sample
  --sections LIST    comma-separated sections (default: ${DEFAULT_SECTIONS})
  -h, --help         print this help and exit without contacting the app
`;
const VALUE_FLAGS = new Set(['--out', '--plan', '--limit', '--only', '--sections']);
const BOOLEAN_FLAGS = new Set(['--plan-only', '--help', '-h']);
const argv = process.argv.slice(2);
function parseArguments(values) {
  const parsed = new Map();
  for (let index = 0; index < values.length; index += 1) {
    const flag = values[index];
    if (BOOLEAN_FLAGS.has(flag)) {
      parsed.set(flag === '-h' ? '--help' : flag, true);
    } else if (VALUE_FLAGS.has(flag)) {
      const value = values[index + 1];
      if (value === undefined || value.startsWith('--')) return { error: `${flag} needs a value` };
      parsed.set(flag, value);
      index += 1;
    } else {
      return { error: `unknown argument: ${flag}` };
    }
  }
  return { parsed };
}
const { parsed: options, error: argumentError } = parseArguments(argv);
if (argumentError) {
  process.stderr.write(`${argumentError}\n\n${USAGE}`);
  process.exit(2);
}
if (options.get('--help')) {
  process.stdout.write(USAGE);
  process.exit(0);
}
const arg = (name, fallback) => (options.has(name) ? options.get(name) : fallback);
const LIMIT = Number(arg('--limit', '100000'));
if (!Number.isFinite(LIMIT) || LIMIT < 1) {
  process.stderr.write(`--limit must be a positive number\n\n${USAGE}`);
  process.exit(2);
}
const ONLY = arg('--only', null)?.split(',');
const OUT = path.resolve(arg('--out', path.join(SCRATCH_DIR, `raw-${today}.json`)));
fs.mkdirSync(path.dirname(OUT), { recursive: true });
const PLAN_ONLY = Boolean(options.get('--plan-only'));
const PLAN_IN = arg('--plan', null);
const SECTIONS = arg('--sections', DEFAULT_SECTIONS).split(',');

const require = createRequire(path.join(ROOT, 'package.json'));
const { Client } = await import(require.resolve('@modelcontextprotocol/client'));
const { StdioClientTransport } = await import(require.resolve('@modelcontextprotocol/client/stdio'));
process.stderr.write(`collector output: ${OUT}\n`);
const want = (section) => SECTIONS.includes(section);
const seeds = JSON.parse(fs.readFileSync(path.join(ROOT, 'scripts/matching-corpus/seeds.json'), 'utf8'));

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const log = (...a) => console.error(new Date().toISOString().slice(11, 19), ...a);

// ---------- MCP ----------
const client = new Client({ name: 'burrata-matching-corpus', version: '1.0.0' });
await client.connect(new StdioClientTransport({ command: 'node', args: [path.join(ROOT, 'mcp/server.js')], stderr: 'pipe' }));

async function call(name, args = {}, { timeout = 70_000, retries = 4 } = {}) {
  for (let attempt = 0; ; attempt++) {
    let res;
    try {
      res = await client.callTool({ name, arguments: args }, { timeout });
    } catch (error) {
      if (attempt >= 1) throw error;
      await sleep(2000);
      continue;
    }
    const body = res.structuredContent ?? (() => {
      const text = (res.content ?? []).find((c) => c.type === 'text')?.text;
      try { return JSON.parse(text); } catch { return { error: { message: text } }; }
    })();
    const code = body?.error?.code ?? '';
    const message = body?.error?.message ?? '';
    if (res.isError || body?.error) {
      if ((code === 'RATE_LIMITED' || /rate.?limit/i.test(message)) && attempt < retries) {
        const wait = 30_000 * 2 ** attempt;
        log(`rate limited on ${name}; backing off ${wait / 1000}s`);
        await sleep(wait);
        continue;
      }
      const err = new Error(`${name}: ${code} ${message}`.trim());
      err.code = code;
      throw err;
    }
    return body?.result ?? body;
  }
}
const tryCall = async (...a) => { try { return await call(...a); } catch (e) { return { __error: String(e.message ?? e) }; } };

// ---------- sanitising ----------
const DROP_KEY = /^(\w*path|filePath|files?|localFile\w*|\w*token\w*|\w*secret\w*|cookies?|authorization|password|headers|artworkUrls?|artworkAlternates|imageUrls?|thumbnails?|streamUrl|signature|apiKey|formats|chapters|queue\w*)$/i;
const hashId = (s) => createHash('sha256').update(s).digest('hex').slice(0, 16);
function sanitiseId(id) {
  if (typeof id !== 'string') return id;
  const m = /^(subsonic|jellyfin|local|asset|file):(.*)$/.exec(id);
  return m ? `${m[1]}:sha-${hashId(m[2])}` : id;
}
function sanitiseString(s, key) {
  if (/^(\/|~\/|[A-Za-z]:\\)/.test(s)) return '<local-path>';
  if (/^https?:\/\//.test(s)) {
    try {
      const u = new URL(s);
      if (/googlevideo|sndcdn\.com\/.*\?|bcbits.*token|\/rest\/|\/Audio\/|stream/i.test(u.href) && u.search) return `${u.origin}${u.pathname}`;
      if (u.search && /(token|sig|key|auth|expire|policy|u=|t=|s=)/i.test(u.search)) return `${u.origin}${u.pathname}`;
      if (/^(subsonic|jellyfin)/.test(key ?? '')) return '<server-url>';
      if (/^(192\.168|10\.|127\.|localhost)/.test(u.hostname)) return '<server-url>';
    } catch { /* keep */ }
  }
  if (/^(subsonic|jellyfin):/.test(s)) return sanitiseId(s);
  return s;
}
function sanitise(value, key = '') {
  if (Array.isArray(value)) return value.map((v) => sanitise(v, key));
  if (value && typeof value === 'object') {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      if (DROP_KEY.test(k) && k !== 'sourceUrl' && k !== 'sourcePageUrl') continue;
      out[k] = sanitise(v, k);
    }
    return out;
  }
  if (typeof value === 'string') return sanitiseString(value, key);
  return value;
}

// ---------- diagnostics summary ----------
const KEEP_FULL = new Set([
  'resolved_recording_assessment', 'full_identity_check', 'extract_and_validate_end', 'resolution_end',
  'candidate_gate', 'mapping_resolve_end', 'mapped_direct_youtube_end', 'alias_lookup_skipped',
  'playback_candidate_search_cache_hit', 'playback_candidate_search_cache_miss', 'preview_audio_cache_hit',
  'preview_audio_cache_miss', 'classical_disc_lookup_end', 'bandcamp_linked_album_lookup_end', 'search_end',
]);
function summariseReport(report) {
  const events = report?.events ?? [];
  const phases = {};
  const kept = [];
  const gateRows = [];
  for (const e of events) {
    phases[e.phase] = (phases[e.phase] ?? 0) + 1;
    const d = e.details ?? {};
    if (e.phase === 'candidate_gate_evidence_rows') {
      for (const r of d.rows ?? []) {
        if (r.accepted || r.ordinal <= 6) {
          gateRows.push({
            provider: e.provider, ordinal: r.ordinal, accepted: r.accepted, gate: r.gate,
            url: r.sourcePageUrl, durationSeconds: r.candidateDurationSeconds,
            catalogDurationSeconds: r.catalogDurationSeconds, action: r.sharedAction,
            relationship: r.sharedRelationship, reasons: r.sharedReasons, dimensions: r.sharedDimensions,
          });
        }
      }
    } else if (KEEP_FULL.has(e.phase) || /(reject|fail|error|mismatch|verify|alias|fallback)/.test(e.phase)) {
      kept.push({ phase: e.phase, provider: e.provider, elapsedMs: e.elapsedMs, details: sanitise(d) });
    }
  }
  const mapped = events.some((e) => e.phase === 'mapping_resolve_end' && e.details?.ok);
  const searchCacheHit = events.some((e) => /search_cache(_waited)?_hit/.test(e.phase));
  const previewCacheHit = events.some((e) => e.phase === 'preview_audio_cache_hit');
  return { eventCount: events.length, phases, mappedVerifiedSource: mapped, searchCacheHit, previewCacheHit, events: kept, gateRows: sanitise(gateRows) };
}

// ---------- playback ----------
const TERMINAL = new Set(['playing', 'paused', 'failed', 'error', 'stopped', 'ended', 'idle']);
function trimCandidate(c) {
  if (!c) return null;
  const sm = c.sourceMetadata ?? {};
  const { matching, ...meta } = sm;
  return sanitise({
    id: c.id, provider: c.provider, title: c.title, uploader: c.uploader, url: c.url,
    durationSeconds: c.durationSeconds, official: c.official, confidence: c.confidence,
    permission: c.permission, score: c.score, reasons: c.reasons, sourceMetadata: meta,
    matching: matching ?? null,
  });
}
async function playOnce(trackId) {
  const operationId = randomUUID();
  const t0 = Date.now();
  const receipt = await tryCall('play_tracks_queued', { trackIds: [trackId], operationId });
  if (receipt.__error) return { operationId, outcome: 'request_error', error: receipt.__error };
  let state = null;
  let terminalSeen = 0;
  while (Date.now() - t0 < 45_000) {
    await sleep(700);
    const s = await tryCall('playback_state', { limit: 1 });
    if (s.__error) continue;
    state = s;
    const ours = s.trackId === trackId || s.diagnostics?.operationId === operationId;
    if (ours && TERMINAL.has(s.status)) {
      if (s.status !== 'playing' || s.diagnostics?.firstAudioMs != null || ++terminalSeen > 3) break;
    }
  }
  const wallMs = Date.now() - t0;
  const op = await tryCall('get_playback_operation', { operationId });
  const diagOp = state?.diagnostics?.operationId ?? operationId;
  let report = await tryCall('get_playback_diagnostics_report', { operationId: diagOp, includeDetails: true, limit: 100 });
  if (!report.__error && (report.events?.length ?? 0) === 100) {
    const more = await tryCall('get_playback_diagnostics_report', { operationId: diagOp, includeDetails: true, limit: 100, offset: 100 });
    if (!more.__error) report.events = [...(more.events ?? []), ...report.events];
  }
  await tryCall('pause_playback', {});
  const status = state?.status ?? 'unknown';
  const outcome = status === 'playing' || (status === 'paused' && state?.candidate) ? 'played'
    : status === 'failed' || status === 'error' ? 'failed' : `timeout:${status}`;
  return {
    operationId: diagOp, outcome, status, wallMs,
    firstAudioMs: state?.diagnostics?.firstAudioMs ?? null,
    sourceReadyMs: state?.diagnostics?.sourceReadyMs ?? null,
    playerMessage: state?.playerMessage ?? null,
    failure: state?.failure ?? null,
    operationDetail: op?.detail ?? null,
    request: state?.trackId === trackId ? sanitise(state?.track ?? null) : null,
    candidate: trimCandidate(state?.candidate),
    diagnostics: report.__error ? { error: report.__error } : summariseReport(report),
  };
}

async function searchAndAssess(trackId, saved) {
  const res = await tryCall('search_audio_sources', { trackId, providers: ['youtube'] }, { timeout: 60_000 });
  if (res.__error) return { error: res.__error };
  const items = (res.items ?? []).slice(0, 8);
  const out = [];
  for (const [i, item] of items.entries()) {
    let assessment = null;
    if (saved && i < 6) {
      const a = await tryCall('assess_download_source', { trackId, candidate: item });
      assessment = a.__error ? { error: a.__error } : { action: a.action, relationship: a.relationship, reasons: a.reasons, dimensions: a.dimensions, proofStrength: a.proofStrength };
    }
    out.push({ ...trimCandidate(item), assessment });
  }
  return { candidates: out };
}

// ---------- plan ----------
const norm = (s) => (s ?? '').normalize('NFKC').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
const looseIncludes = (a, b) => norm(a).includes(norm(b)) || norm(b).includes(norm(a));
function pickMusicBrainz(items, seed) {
  const baseTitle = seed.title.replace(/\s*\([^)]*\)\s*$/, '');
  const firstArtist = seed.artist.split(/ feat\.? /i)[0];
  const good = items.filter((t) => looseIncludes(t.artist, firstArtist) && norm(t.title).startsWith(norm(baseTitle)) && t.durationSeconds);
  const wantsVersion = /\(/.test(seed.title);
  const exact = good.filter((t) => norm(t.title) === norm(seed.title));
  return (wantsVersion ? exact[0] ?? good.find((t) => /\(/.test(t.title)) : exact[0]) ?? good[0] ?? null;
}

async function buildPlan(only) {
  const plan = [];
  const add = (entry) => { if (!plan.some((p) => p.trackId === entry.trackId)) plan.push(entry); };
  for (const e of want('explicit') ? seeds.explicit ?? [] : []) add({ ...e });
  // history first: it changes once we start playing.
  const hist = !want('history') ? { items: [] } : await tryCall('list_playback_history', { limit: 60, offset: 40 });
  if (!hist.__error) {
    const picks = (hist.items ?? []).filter((h) => h.track?.id && !/^radio/.test(h.provider ?? '')).filter((h, i, a) => a.findIndex((x) => x.track.id === h.track.id) === i);
    for (const h of picks.slice(0, seeds.history)) add({ entry: 'history', provider: h.track.provider, genre: null, trackId: h.track.id, label: `${h.track.artist} - ${h.track.title}` });
  }
  for (const seed of want('musicbrainz') ? seeds.musicbrainz : []) {
    const res = await tryCall('search_tracks', { query: `${seed.artist} - ${seed.title}`, providers: ['musicbrainz'] });
    const pick = res.__error ? null : pickMusicBrainz(res.items ?? [], seed);
    if (pick) add({ entry: 'search:musicbrainz', provider: 'musicbrainz', genre: seed.genre, known: seed.known ?? null, trackId: pick.id, label: `${pick.artist} - ${pick.title}` });
    else log('no musicbrainz pick for', seed.artist, seed.title, res.__error ?? '');
  }
  for (const [provider, queries] of Object.entries(want('search') ? seeds.search : {})) {
    for (const q of queries) {
      const res = await tryCall('search_tracks', { query: q, providers: [provider] });
      const pick = (res.items ?? []).find((t) => t.id?.startsWith(`${provider}:`) && t.durationSeconds > 60);
      if (pick) add({ entry: `search:${provider}`, provider, genre: null, trackId: pick.id, label: `${pick.artist} - ${pick.title}` });
      else log('no pick for', provider, q, res.__error ?? '');
    }
  }
  for (const [provider, n] of Object.entries(want('library') ? seeds.library : {})) {
    const first = await tryCall('list_tracks_page', { view: 'library', provider, limit: 1 });
    const total = first.total ?? 0;
    if (!total) { log('no library rows for', provider); continue; }
    for (let i = 0; i < n; i++) {
      const offset = Math.floor(((i + 0.5) / n) * total);
      const page = await tryCall('list_tracks_page', { view: 'library', provider, limit: 1, offset });
      const t = page.items?.[0];
      if (t) add({ entry: `library:${provider}`, provider, genre: t.normalizedGenre ?? t.genre ?? null, trackId: t.id, label: `${t.artist} - ${t.title}`, legacy: ['import', 'lastfm', 'beatport'].includes(provider) });
    }
  }
  const pls = want('playlists') ? await tryCall('list_playlists', { limit: 40 }) : {};
  const playlists = (pls.items ?? []).map((p) => p.playlist ?? p).filter((p) => (p.trackCount ?? 1) > 0);
  for (const p of playlists.slice(0, seeds.playlists * 3).filter((_, i) => i % 3 === 0)) {
    const detail = await tryCall('get_playlist', { playlistId: p.id, limit: 20 });
    const tracks = detail.tracks ?? detail.items ?? [];
    const t = tracks[Math.min(3, tracks.length - 1)]?.track ?? tracks[Math.min(3, tracks.length - 1)];
    if (t?.id) add({ entry: 'playlist', provider: t.provider, genre: null, trackId: t.id, label: `${t.artist} - ${t.title}` });
  }
  // Spotify artist / album pages: seeded from artist ids on saved Spotify rows.
  const sp = want('spotifyAlbums') ? await tryCall('list_tracks_page', { view: 'library', provider: 'spotify', limit: 100, offset: 0 }) : {};
  const artistIds = [...new Set((sp.items ?? []).map((t) => t.provenance?.artistId).filter(Boolean))].slice(0, seeds.spotifyAlbums);
  for (const artistId of artistIds) {
    const artist = await tryCall('get_remote_artist', { artistId });
    if (artist.__error) { log('remote artist', artist.__error); continue; }
    const releases = (artist.albums ?? artist.releases ?? []).filter((a) => (a.totalTracks ?? 2) > 1);
    const album = releases[Math.floor(releases.length / 2)] ?? releases[0];
    const albumId = album?.id?.replace(/^spotify:(album:)?/, '');
    if (!albumId) continue;
    const tracks = await tryCall('get_remote_album_tracks', { albumId });
    const list = tracks.tracks ?? tracks.items ?? [];
    const t = list[Math.min(1, list.length - 1)];
    if (t?.id) add({ entry: 'spotify:album', provider: 'spotify', genre: null, trackId: t.id.startsWith('spotify:') ? t.id : `spotify:${t.id}`, label: `${t.artist} - ${t.title}` });
    await sleep(1500);
  }
  for (const r of want('releaseTracks') ? seeds.releaseTracks : []) {
    const artists = await tryCall('search_artists', { query: r.artist });
    const a = (artists.results ?? []).find((x) => norm(x.name) === norm(r.artist)) ?? artists.results?.[0];
    if (!a) continue;
    const disc = await tryCall('get_artist_discography', { artist: a.artist });
    const rel = (disc.items ?? []).find((x) => x.primaryType === 'Album');
    if (!rel) continue;
    const { artworkUrls, ...release } = rel;
    let tracks = await tryCall('get_release_tracks', { release, artist: a.artist });
    if (tracks.__error) { log('release tracks', tracks.__error); continue; }
    const list = tracks.tracks ?? tracks.items ?? [];
    const t = list[Math.min(r.pick, list.length - 1)];
    if (t?.id) add({ entry: 'release:musicbrainz', provider: t.provider, genre: null, trackId: t.id, label: `${t.artist} - ${t.title}` });
  }
  return plan;
}

// ---------- main ----------
await tryCall('set_volume', { volume: 0 });
let plan;
if (PLAN_IN) plan = JSON.parse(fs.readFileSync(PLAN_IN, 'utf8'));
else {
  plan = await buildPlan();
  fs.writeFileSync(OUT.replace(/\.json$/, '.plan.json'), JSON.stringify(plan, null, 1));
}
log(`plan: ${plan.length} tracks`);
if (PLAN_ONLY) { await client.close(); process.exit(0); }

const existing = fs.existsSync(OUT) ? JSON.parse(fs.readFileSync(OUT, 'utf8')) : null;
const results = existing?.results ?? [];
const done = new Set(results.map((r) => r.trackId));
let n = 0;
for (const item of plan) {
  if (n >= LIMIT) break;
  if (ONLY && !ONLY.some((tag) => item.entry.includes(tag) || item.known === tag || item.trackId === tag)) continue;
  if (done.has(sanitiseId(item.trackId))) continue;
  n++;
  log(`[${n}] ${item.entry} ${item.trackId} ${item.label}`);
  const saved = !!(await tryCall('get_track', { trackId: item.trackId })).track;
  const cold = await playOnce(item.trackId);
  await sleep(1500);
  const warm = await playOnce(item.trackId);
  const search = await searchAndAssess(item.trackId, saved);
  if (JSON.stringify(warm.request) === JSON.stringify(cold.request)) warm.request = 'sameAsCold';
  const record = {
    ...item, trackId: sanitiseId(item.trackId), savedInLibrary: saved,
    verifiedSourceBeforeFirstPlay: cold.diagnostics?.mappedVerifiedSource ?? null,
    cold, warm, search,
  };
  results.push(record);
  log(`   cold=${cold.outcome} ${cold.firstAudioMs}ms mapped=${record.verifiedSourceBeforeFirstPlay} | warm=${warm.outcome} ${warm.firstAudioMs}ms | ${cold.candidate?.title ?? cold.failure?.category ?? ''}`);
  fs.writeFileSync(OUT, JSON.stringify({ schemaVersion: 1, collectedOn: today, generator: 'scripts/matching-corpus/collect.mjs', results }, null, 0));
  await sleep(1000);
}
await tryCall('pause_playback', {});
await client.close();
log('done', results.length);
