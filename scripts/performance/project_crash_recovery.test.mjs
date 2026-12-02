import test from 'node:test';
import assert from 'node:assert/strict';
import { projectCrashRecovery } from './project_crash_recovery.mjs';

const identity = {
  sourceCommit: 'a'.repeat(40), sourceRunId: '46823097998',
  installerSha256: 'b'.repeat(64), binarySha256: 'c'.repeat(64),
};
export const installed = {
  ...identity, schemaVersion: 1, platform: 'linux', status: 'passed',
  checks: {
    nativeAudio: { sampled: true }, queueUndo: { observedBranch: 'C' },
    startupTiming: { launchToInteractiveMs: 310 },
  },
};

export function fixture() {
  const cases = {};
  for (const [index, name] of [
    'startupCrash', 'gracefulExit', 'failedFinalWrite', 'contention', 'advancing',
    'queueEdit', 'pausedSeek', 'restartNormally', 'secondCrash',
  ].entries()) {
    const clean = ['gracefulExit', 'restartNormally'].includes(name);
    const atMs = (index + 1) * 10_000;
    const readyAtMs = atMs + 100;
    const playback = { entryId: 'b', generation: 1, seekSerial: 2, status: 'playing' };
    const queue = [
      { entryId: 'a', trackId: 'same', localPath: '/private/never-export' },
      { entryId: 'b', trackId: 'same' },
    ];
    const checkpoint = {
      queueRevision: 7, sessionQueueRevision: 7, currentEntryId: 'b',
      queue, position: 12, repeat: 'all', shuffle: false, volume: 0.5,
    };
    const values = {
      previous: {
        launchId: name === 'secondCrash' ? 'restartNormally-after' : `${name}-before`,
        mode: name === 'restartNormally' ? 'safe' : 'normal', ready: name !== 'startupCrash',
      },
      exit: { atMs, kind: clean || name === 'failedFinalWrite' ? 'graceful' : 'abrupt',
        marker: clean ? 'clean' : 'unclean', barrierStartedAtMs: atMs - 400,
        finalWrite: clean ? 'committed' : 'failed', restartNormally: name === 'restartNormally' },
      launch: { launchId: `${name}-after`, readyAtMs, mode: clean ? 'normal' : 'safe', status: 'paused' },
      durable: { ...checkpoint, committedAtMs: atMs - 300, generation: 1, seekSerial: 2 },
      restored: checkpoint,
      audio: { fromMs: readyAtMs, toMs: readyAtMs + 3000, consumedFrames: 0, explicitPlayMs: null },
      earlierSample: { ...playback, atMs: atMs - 500, position: 12 },
      sample: { ...playback, atMs: atMs - 100, position: 13, advancedFrames: 16_000 },
      change: { ...playback, atMs: atMs - 600, completedAtMs: atMs - 400, ackAtMs: atMs - 200,
        queueRevision: 7, position: 12, queue, status: 'paused' },
      fault: { kind: name === 'contention' ? 'sqliteBusy' : 'finalWrite', startedAtMs: atMs - 250,
        failedAtMs: atMs - 200, attemptedQueueRevision: 7, attemptedPosition: 13,
        retryAtMs: atMs - 100, heldThroughExit: true },
    };
    cases[name] = Object.entries(values).map(([type, value]) => ({ type, value }));
  }
  return {
    ...identity, isolatedProfile: true, privateSink: true, syntheticAudio: true, cases,
    startup: { baselineMs: 310, markerEnabledMs: 325 },
  };
}

const observation = (report, name, type) => report.cases[name].find(event => event.type === type).value;

test('maps CI identities and projects typed observation fields only', () => {
  const { status, report, expectedIdentity } = projectCrashRecovery(fixture(), installed);
  assert.equal(status, 'ready');
  assert.deepEqual(expectedIdentity, {
    sourceCommit: identity.sourceCommit, ciRunId: identity.sourceRunId,
    artifactSha256: identity.installerSha256, executableSha256: identity.binarySha256,
  });
  assert.deepEqual(report.cases.queueEdit.change.queue, [
    { entryId: 'entry-2', trackId: 'track-1' }, { entryId: 'entry-1', trackId: 'track-1' },
  ]);
  assert.equal(report.cases.pausedSeek.change.completedAtMs, 69_600);
  assert.equal(report.cases.contention.fault.attemptedPosition, 13);
  assert.equal(JSON.stringify(report).includes('/private/'), false);
});

test('never infers a commit or marker from observed UI and never fills an audio interval', () => {
  const capture = fixture();
  capture.cases.queueEdit = capture.cases.queueEdit.filter(event => event.type !== 'durable');
  delete observation(capture, 'startupCrash', 'exit').marker;
  delete observation(capture, 'advancing', 'audio').explicitPlayMs;
  const { status, missing, report } = projectCrashRecovery(capture, installed);
  assert.equal(status, 'inconclusive');
  assert.deepEqual(missing, ['startupCrash.exit.marker', 'advancing.audio.explicitPlayMs', 'queueEdit.durable']);
  assert.equal('durable' in report.cases.queueEdit, false);
  assert.equal('marker' in report.cases.startupCrash.exit, false);
  assert.equal('explicitPlayMs' in report.cases.advancing.audio, false);
});

test('rejects mismatched identities and locally projected Dev results as trust anchors', () => {
  const capture = fixture();
  capture.binarySha256 = 'd'.repeat(64);
  const { status, missing } = projectCrashRecovery(capture, { ...installed, kind: 'dev-harness' });
  assert.equal(status, 'inconclusive');
  assert.deepEqual(missing, ['installed.qualification', 'capture.identity_mismatch:binarySha256']);
});

test('reports absent write evidence and duplicate observations as inconclusive', () => {
  const capture = fixture();
  delete observation(capture, 'contention', 'fault').attemptedPosition;
  capture.cases.failedFinalWrite.push({ type: 'fault', value: {} });
  assert.deepEqual(projectCrashRecovery(capture, installed).missing, [
    'failedFinalWrite.fault', 'contention.fault.attemptedPosition',
  ]);
});

test('private-shaped identities are aliased by type across queue, seek and restart observations', () => {
  const capture = fixture();
  const shared = 'https://private.invalid/user/secret-track?token=PRIVATE_SENTINEL';
  const privateEntry = '/home/private-person/private-library.sqlite#ENTRY_SENTINEL';
  const replace = value => {
    if (value === 'a') return shared;
    if (value === 'b') return privateEntry;
    if (value === 'same' || value === 'restartNormally-after') return shared;
    return value;
  };
  for (const events of Object.values(capture.cases)) {
    for (const { value } of events) {
      for (const key of ['entryId', 'currentEntryId', 'launchId']) {
        if (key in value) value[key] = replace(value[key]);
      }
      for (const item of value.queue ?? []) {
        item.entryId = replace(item.entryId);
        item.trackId = replace(item.trackId);
      }
    }
  }
  const result = projectCrashRecovery(capture, installed);
  assert.equal(result.status, 'ready');
  const { cases } = result.report;
  const { queue, currentEntryId } = cases.queueEdit.durable;
  assert.deepEqual(queue, cases.queueEdit.change.queue);
  assert.deepEqual(queue, cases.queueEdit.restored.queue);
  assert.equal(queue[1].entryId, currentEntryId);
  assert.notEqual(queue[0].entryId, queue[1].entryId);
  assert.equal(queue[0].trackId, queue[1].trackId);
  assert.notEqual(queue[0].entryId, queue[0].trackId);
  assert.equal(cases.pausedSeek.change.entryId, currentEntryId);
  assert.equal(cases.advancing.sample.entryId, currentEntryId);
  assert.equal(cases.restartNormally.launch.launchId, cases.secondCrash.previous.launchId);
  assert.notEqual(cases.restartNormally.launch.launchId, queue[0].trackId);
  assert.doesNotMatch(JSON.stringify(result), /PRIVATE_SENTINEL|ENTRY_SENTINEL|private\.invalid|private-person/);
  assert.equal(observation(capture, 'queueEdit', 'durable').currentEntryId, privateEntry);
});
