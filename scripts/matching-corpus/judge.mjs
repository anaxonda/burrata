#!/usr/bin/env node
// Judge a raw live corpus run and freeze the judged cases as offline fixtures.
//
// usage: node scripts/matching-corpus/judge.mjs RAW.json [--out corpus-v1.json] [--overrides overrides.json] [--stats]
//
// Ground truth is decided only from strong evidence that is independent of
// the matcher's own verdict (see README.md, "Judging rules"). Anything weaker
// stays "unjudged" and is not frozen. Manual decisions (known cases, reviewed
// ambiguities) live in overrides.json and win over the automatic rules.
import fs from 'node:fs';
import path from 'node:path';

const argv = process.argv.slice(2);
const arg = (n, d) => { const i = argv.indexOf(n); return i >= 0 ? argv[i + 1] : d; };
const RAW = argv[0];
const ROOT = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..');
const OUT = arg('--out', path.join(ROOT, 'docs/fixtures/matching-corpus/corpus-v1.json'));
const OVERRIDES = arg('--overrides', path.join(ROOT, 'scripts/matching-corpus/overrides.json'));
const raw = JSON.parse(fs.readFileSync(RAW, 'utf8'));
// Evidence cache: MusicBrainz release titles per requested recording id, so a
// Topic upload naming any release of the bound recording counts as binding
// evidence. Fetched once (1 req/s) and committed next to the fixtures.
const MB_CACHE = path.join(ROOT, 'docs/fixtures/matching-corpus/musicbrainz-recording-releases.json');
const mbCache = fs.existsSync(MB_CACHE) ? JSON.parse(fs.readFileSync(MB_CACHE, 'utf8')) : {};
async function mbReleases(recordingId) {
  if (!recordingId) return null;
  if (mbCache[recordingId]) return mbCache[recordingId];
  await new Promise((r) => setTimeout(r, 1100));
  try {
    const res = await fetch(`https://musicbrainz.org/ws/2/recording/${recordingId}?inc=releases+isrcs&fmt=json`, { headers: { 'User-Agent': 'burrata-matching-corpus/1.0' } });
    if (!res.ok) return null;
    const j = await res.json();
    mbCache[recordingId] = { title: j.title, disambiguation: j.disambiguation || null, lengthMs: j.length ?? null, isrcs: j.isrcs ?? [], releases: [...new Set((j.releases ?? []).map((r) => r.title))] };
    return mbCache[recordingId];
  } catch { return null; }
}
const overrides = fs.existsSync(OVERRIDES) ? JSON.parse(fs.readFileSync(OVERRIDES, 'utf8')) : { cases: {} };

const norm = (s) => (s ?? '').normalize('NFKC').toLowerCase().replace(/[‐-―]/g, '-').replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
const tokens = (s) => new Set(norm(s).split(' ').filter((t) => t.length > 1));
const LEGACY = new Set(['import', 'lastfm', 'beatport']);

function requestIsrcs(track) {
  const out = new Set();
  const add = (v) => { if (typeof v === 'string' && v.trim()) out.add(v.replace(/[^A-Za-z0-9]/g, '').toUpperCase()); };
  add(track?.isrc);
  for (const v of track?.provenance?.catalog?.isrcs ?? []) add(v);
  add(track?.provenance?.remoteCatalog?.isrc);
  return out;
}
function candidateIsrcs(c) {
  const out = new Set();
  const m = c?.sourceMetadata ?? {};
  for (const v of [m.isrc, ...(Array.isArray(m.isrcs) ? m.isrcs : [])]) if (typeof v === 'string' && v) out.add(v.replace(/[^A-Za-z0-9]/g, '').toUpperCase());
  return out;
}
function requestArtists(track) {
  const names = new Set();
  for (const a of track?.provenance?.catalog?.artists ?? []) if (a?.name) names.add(norm(a.name));
  for (const part of (track?.artist ?? '').split(/,|&| feat\.? | ft\.? | x | and /i)) if (part.trim()) names.add(norm(part));
  return names;
}
const baseTitle = (t) => norm((t ?? '').replace(/\s*[([][^)\]]*(feat|ft\.|with )[^)\]]*[)\]]/gi, ''));

// Version / performance markers in a candidate caption that the request lacks.
const MARKERS = [
  ['cover', /\b(karaoke|cover|tribute|in the style of|made famous|as made famous|originally performed|piano version|piano cover|guitar cover|drum cover|bass cover|music box|lullaby|instrumental cover|8[- ]?bit)\b/],
  ['livePerformance', /\b(live|en vivo|ao vivo|en directo|en concierto|unplugged|live at|live from|in concert)\b/],
  ['otherMix', /\b(remix|sped up|slowed|nightcore|8d audio|reverb|bootleg|mashup|rework|extended mix|club mix|dub mix)\b/],
  ['instrumental', /\b(instrumental|karaoke version|backing track|minus one)\b/],
  ['notTheRecording', /\b(reaction|reacts|tutorial|lesson|how to play|chords|full album|album completo|1 hour|10 hours|loop)\b/],
];
function markerKinds(text) {
  const n = ` ${norm(text)} `;
  return MARKERS.filter(([, re]) => re.test(n)).map(([kind]) => kind);
}
function requestText(track) {
  return [track?.title, track?.version, track?.album].filter(Boolean).join(' ');
}
function negativeKind(track, candidate) {
  const captionKinds = markerKinds(`${candidate.title ?? ''} ${candidate.sourceMetadata?.track ?? ''}`);
  const reqKinds = new Set(markerKinds(requestText(track)));
  const extra = captionKinds.filter((k) => !reqKinds.has(k));
  if (!extra.length) return null;
  // A request from a concert/festival/session release may itself be a live
  // recording whose catalog title omits the annotation (e.g. College Concert).
  if (extra[0] === 'livePerformance' && /\b(concert|concerts|festival|tour|session|sessions|bootleg)\b/.test(norm(requestText(track)))) return null;
  // A request that is itself a live/remix/etc. edition is never contrasted on that axis.
  return extra[0];
}
function differentArtistTopic(track, candidate) {
  const m = candidate.sourceMetadata ?? {};
  if (!/ - Topic$/.test(candidate.uploader ?? m.channel ?? '') || !Array.isArray(m.artists) || !m.artists.length) return false;
  if (norm(m.track ?? candidate.title) !== baseTitle(track.title)) return false;
  const latin = (s) => /^[\p{Script=Latin}\p{N}\p{P}\p{Z}\p{S}]+$/u.test(s);
  if (![track.artist, ...m.artists].every(latin)) return false;
  const req = new Set([...requestArtists(track)].flatMap((n) => [...tokens(n)]));
  return m.artists.every((a) => [...tokens(a)].every((t) => !req.has(t)));
}
function positiveEvidence(track, candidate, mb) {
  const evidence = [];
  const ri = requestIsrcs(track);
  for (const v of mb?.isrcs ?? []) ri.add(v.toUpperCase());
  const ci = candidateIsrcs(candidate);
  if (ri.size && ci.size && [...ci].some((v) => ri.has(v))) evidence.push('isrcAgreement');
  const m = candidate.sourceMetadata ?? {};
  const dur = Math.abs((candidate.durationSeconds ?? m.duration ?? 0) - (track.durationSeconds ?? -999));
  // YouTube auto-generated (Topic / "Provided to YouTube") uploads carry the
  // distributor's album, track and artist fields.
  const generatedAlbum = m.topicAlbum ?? m.youtubeGeneratedAlbum ?? null;
  const topic = / - Topic$/.test(candidate.uploader ?? m.channel ?? '') || !!m.youtubeGeneratedAlbum;
  const reqArtists = requestArtists(track);
  const artistsAgree = Array.isArray(m.artists) && m.artists.some((a) => reqArtists.has(norm(a)));
  if (topic && generatedAlbum && track.album && norm(generatedAlbum) === norm(track.album)
      && baseTitle(m.track ?? candidate.title) === baseTitle(track.title) && artistsAgree && dur <= 2) {
    evidence.push('topicSameAlbumTitleArtistRuntime');
  } else if (topic && generatedAlbum && mb?.releases?.some((t) => norm(t) === norm(generatedAlbum))
      && baseTitle(m.track ?? candidate.title) === baseTitle(track.title) && artistsAgree && dur <= 2) {
    evidence.push('topicReleaseOfBoundMusicBrainzRecording');
  }
  return evidence;
}

function trimCandidate(c) {
  if (!c) return null;
  const { matching, assessment, ...rest } = c;
  return rest;
}
function trimRequest(t) {
  if (!t) return null;
  const { dateAdded, rank, favorite, localAvailability, ...rest } = t;
  return rest;
}
const POS_EXPECT = { Search: { Balanced: 'pass', Flexible: 'pass' }, Resolved: { Exact: 'any', Balanced: 'accept', Flexible: 'accept' } };
const NEG_EXPECT = { Search: { Balanced: 'any', Flexible: 'any' }, Resolved: { Exact: 'reject', Balanced: 'reject', Flexible: 'reject' } };

const cases = [];
const stats = [];
const slug = (s) => norm(s).replace(/ /g, '-').slice(0, 48);
for (const r of raw.results) {
  const request = r.cold?.request ?? r.warm?.request;
  const played = r.cold?.candidate;
  const legacy = LEGACY.has(r.provider) || r.legacy === true;
  const row = {
    trackId: r.trackId, entry: r.entry, provider: r.provider, genre: r.genre, legacy, known: r.known ?? null,
    cold: r.cold?.outcome, warm: r.warm?.outcome, coldMs: r.cold?.firstAudioMs, warmMs: r.warm?.firstAudioMs,
    verifiedSourceBeforeFirstPlay: r.verifiedSourceBeforeFirstPlay, warmMapped: r.warm?.diagnostics?.mappedVerifiedSource ?? null,
    failure: r.cold?.failure?.category ?? null, playedVerdict: 'unjudged', playedCandidate: played ? `${played.title} | ${played.uploader ?? ''} | ${played.durationSeconds}` : null,
  };
  stats.push(row);
  if (!request) continue;
  const base = `${slug(r.label)}`;
  const meta = { genre: r.genre ?? null, entryPoint: r.entry, requestProvider: r.provider, legacy, known: r.known ?? null,
    live: { cold: row.cold, warm: row.warm, coldFirstAudioMs: row.coldMs, warmFirstAudioMs: row.warmMs, verifiedSourceBeforeFirstPlay: row.verifiedSourceBeforeFirstPlay } };
  const pinnedSelf = played && played.id === r.trackId;
  const recordingId = request.provenance?.catalog?.provider === 'musicbrainz' ? request.provenance.catalog.recordingId : null;
  const mb = recordingId && played && (/ - Topic$/.test(played.uploader ?? '') || played.sourceMetadata?.youtubeGeneratedAlbum || played.sourceMetadata?.topicAlbum) ? await mbReleases(recordingId) : null;
  const consider = [];
  if (played && !pinnedSelf) consider.push({ c: played, origin: 'played' });
  let negatives = 0;
  for (const c of r.search?.candidates ?? []) if (c.id !== played?.id) consider.push({ c, origin: 'search' });
  for (const { c, origin } of consider) {
    const key = `${base}--${(c.id ?? '').replace(/[^A-Za-z0-9]+/g, '-')}`;
    const manual = overrides.cases?.[key];
    let polarity = null; let groundTruth = null; let evidence = [];
    const neg = negativeKind(request, c);
    const pos = positiveEvidence(request, c, mb);
    if (manual) { ({ polarity, groundTruth, evidence = [] } = manual); }
    else if (pos.length && !neg) { polarity = 'positive'; groundTruth = 'sameRecording'; evidence = pos; }
    else if (neg) { polarity = 'negative'; groundTruth = neg; evidence = [`captionMarker:${neg}`]; }
    else if (differentArtistTopic(request, c)) { polarity = 'negative'; groundTruth = 'differentArtist'; evidence = ['topicArtistsDisjoint'] ; }
    if (origin === 'played') row.playedVerdict = polarity ? `${polarity}:${groundTruth}` : 'unjudged';
    if (!polarity || polarity === 'unjudged') continue;
    if (polarity === 'negative' && origin === 'search' && ++negatives > 2) continue;
    if (polarity === 'positive' && origin === 'search' && !manual) continue; // search metadata is too thin for a Resolved positive
    cases.push({
      id: key, ...meta, origin, polarity, groundTruth, evidence,
      expected: manual?.expected ?? (polarity === 'positive' ? POS_EXPECT : NEG_EXPECT),
      ...(manual?.knownFailure ? { knownFailure: manual.knownFailure } : {}),
      ...(manual?.flexibleOptions ? { flexibleOptions: manual.flexibleOptions } : {}),
      ...(manual?.note ? { note: manual.note } : {}),
      liveVerdict: c.matching?.assessment ? { action: c.matching.assessment.action, relationship: c.matching.assessment.relationship, level: c.matching.level } : c.assessment ? { action: c.assessment.action, relationship: c.assessment.relationship, level: 'downloadVerification' } : null,
      request: trimRequest(request), candidate: trimCandidate(c),
    });
  }
}
for (const [id, extra] of Object.entries(overrides.extraCases ?? {})) cases.push({ id, ...extra });

const fixture = {
  schemaVersion: 1, fixtureId: 'burrata.matching-corpus.v1', status: 'judged-from-live-run; labels-frozen',
  collectedOn: raw.collectedOn, frozenOn: new Date().toISOString().slice(0, 10), source: path.basename(RAW),
  purpose: 'Real-world request/candidate pairs captured from the running app across genres, UI entry points and cold/warm plays; ground truth decided only from strong evidence. See README.md.',
  cases,
};
fs.writeFileSync(MB_CACHE, JSON.stringify(mbCache, null, 1) + '\n');
if (!argv.includes('--stats-only')) fs.writeFileSync(OUT, JSON.stringify(fixture, null, 1) + '\n');
const count = (f) => cases.filter(f).length;
console.log(`cases=${cases.length} positive=${count((c) => c.polarity === 'positive')} negative=${count((c) => c.polarity === 'negative')} played=${count((c) => c.origin === 'played')}`);
if (argv.includes('--stats') || argv.includes('--stats-only')) {
  fs.writeFileSync(OUT.replace(/\.json$/, '.live-stats.json'), JSON.stringify(stats, null, 1) + '\n');
  for (const s of stats) console.log([s.entry, s.provider, s.legacy ? 'LEGACY' : '', s.cold, s.warm, s.coldMs, s.warmMs, s.verifiedSourceBeforeFirstPlay, s.failure ?? '', s.playedVerdict, s.trackId.slice(0, 30), s.playedCandidate?.slice(0, 80)].join(' | '));
}
