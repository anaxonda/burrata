import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { copyFile, mkdir, mkdtemp, open, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const artist = { provider: 'musicbrainz', id: '00000000-0000-4000-8000-000000000001' };
const ref = `${artist.provider}:${artist.id}`;
const candidate = {
  artist: { provider: 'discogs', id: '1234' },
  name: 'Synthetic Artist | <Example>',
  isLabel: false,
  officialChannel: false,
  catalogAvailable: true,
  crossReferences: ['https://example.invalid/private-link'],
  sharedIsrcs: ['ZZZZZ2600001'],
  sharedReleases: ['Moonlight Over the Salt Flats'],
  sharedTracks: ['a'.repeat(300), 'Second Track', 'Third Track', 'Fourth Track Omitted'],
  uniqueInProvider: true,
  uniqueInMusicbrainz: false,
  uniqueNameEligible: true,
  contradictionReasons: ['genres_disjoint'],
  strict: 'unlinked',
  balanced: 'link:R1',
  relaxed: 'link:R1',
  custom: null,
};

function success(name, args, result) {
  return { name, arguments: args, response: {
    content: [{ type: 'text', text: 'raw response text omitted from report' }],
    structuredContent: { result },
    isError: false,
  } };
}

const preview = success('preview_artist_links', { artist }, {
  anchor: artist,
  name: 'Synthetic Artist',
  providers: {
    bandcamp: [],
    discogs: [candidate, {
      ...candidate,
      artist: { provider: 'discogs', id: '5678' },
      catalogAvailable: false,
      strict: 'manuallyUnlinked',
      balanced: 'manuallyUnlinked',
      relaxed: 'manuallyUnlinked',
    }],
  },
  unavailableProviders: ['spotify'],
});

async function harness(t) {
  const root = await mkdtemp(join(tmpdir(), 'artist-link-eval-test-'));
  t.after(() => rm(root, { recursive: true, force: true }));
  const script = join(root, 'scripts', 'artist-link-eval');
  const report = join(root, '.cache', 'artist-link-eval.md');
  const fixture = join(root, 'fixture.json');
  await mkdir(join(root, 'scripts'));
  await writeFile(join(root, 'package.json'), '{"type":"module"}');
  await copyFile(new URL('./artist-link-eval', import.meta.url), script);
  return {
    report,
    run: async (calls, ...args) => {
      await writeFile(fixture, JSON.stringify(calls));
      // This temporary checkout contains no bridge or MCP packages.
      const env = { ...process.env };
      delete env.NODE_TEST_CONTEXT;
      const stdoutPath = join(root, 'stdout');
      const stderrPath = join(root, 'stderr');
      const stdoutFile = await open(stdoutPath, 'w');
      const stderrFile = await open(stderrPath, 'w');
      let status;
      try {
        const child = spawn(process.execPath, [script, '--offline', fixture, ...args], {
          cwd: tmpdir(), env, stdio: ['ignore', stdoutFile.fd, stderrFile.fd],
        });
        const timer = setTimeout(() => child.kill(), 5_000);
        try { [status] = await once(child, 'exit'); }
        finally { clearTimeout(timer); }
      } finally {
        await stdoutFile.close();
        await stderrFile.close();
      }
      const stdout = await readFile(stdoutPath, 'utf8');
      const stderr = await readFile(stderrPath, 'utf8');
      return { status, stdout, stderr };
    },
  };
}

test('explicit refs issue one read-only preview and produce a private bounded report', async t => {
  const { run, report } = await harness(t);
  const result = await run([preview], ref, ref);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, 'Artist link evaluation report saved.\n');
  assert.equal(result.stderr, '');
  const output = await readFile(report, 'utf8');
  assert.match(output, /\| Strict \| Balanced \| Relaxed \|/);
  assert.match(output, /Synthetic Artist &#124; &#60;Example&#62; \(discogs:1234\) \| unlinked \| link:R1 \| link:R1 \|/);
  assert.match(output, /discogs:5678\) \| manuallyUnlinked \| manuallyUnlinked \| manuallyUnlinked \|/);
  assert.match(output, /Cross-references: 1.*ZZZZZ2600001.*Moonlight Over the Salt Flats/);
  assert.match(output, /Tracks \(4\): a{100}…, Second Track, Third Track/);
  assert.match(output, /genres&#95;disjoint.*Unique in MusicBrainz: no/);
  assert.match(output, /discogs:5678.*Catalog: no/);
  assert.match(output, /\| spotify \| — \| — \| — \| — \| Provider unavailable \|/);
  assert.match(output, /\| bandcamp \| — \| — \| — \| — \| No candidates \|/);
  assert.doesNotMatch(output, /Fourth Track Omitted|private-link|raw response text|a{101}/);
  if (process.platform !== 'win32') assert.equal((await stat(report)).mode & 0o777, 0o600);
});

test('sampling reads exactly one bounded artist page and uses the provider ID', async t => {
  const { run, report } = await harness(t);
  for (const [limit, offset, args] of [[10, 0, []], [2, 7, ['--sample-size', '2', '--offset', '7']]]) {
    const list = success('list_library_entities', { kind: 'artist', limit, offset }, {
      items: [
        { id: 'artist:synthetic-library-id', provider: artist.provider, providerId: artist.id, kind: 'artist' },
        { id: 'artist:metadata:local-only', provider: null, providerId: null, kind: 'artist' },
      ],
      total: 500,
    });
    const result = await run([list, preview], ...args);
    assert.equal(result.status, 0, result.stderr);
    assert.match(await readFile(report, 'utf8'), /Skipped 1 without a supported catalog reference/);
  }
});

test('unexpected calls, mutating fixture entries and invalid sample sizes fail closed', async t => {
  const { run, report } = await harness(t);
  const mutation = { name: 'apply_artist_link', arguments: { artist } };
  const wrongArgs = { ...preview, arguments: { artist, settings: { preset: 'strict' } } };
  for (const calls of [[mutation], [preview, mutation], [wrongArgs]]) {
    const result = await run(calls, ref);
    assert.equal(result.status, 1);
    assert.match(result.stderr, /Offline request mismatch|Unused offline fixture calls/);
    assert.doesNotMatch(result.stderr, /apply_artist_link|00000000/);
  }
  assert.equal((await run([], '--sample-size', '31')).status, 1);
  await assert.rejects(stat(report), { code: 'ENOENT' });
});

test('an unavailable anchor yields a safe report entry and nonzero exit', async t => {
  const { run, report } = await harness(t);
  const failure = {
    ...preview,
    response: { isError: true, structuredContent: { error: { message: 'private error body' } } },
  };
  const result = await run([failure], ref);
  assert.equal(result.status, 1);
  assert.equal(result.stderr, 'Report saved with one or more unavailable artist previews.\n');
  const output = await readFile(report, 'utf8');
  assert.match(output, /Preview unavailable for musicbrainz:/);
  assert.doesNotMatch(output, /private error body/);
});
