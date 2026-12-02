import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyCrashRecovery } from './verify_crash_recovery.mjs';

const expectedIdentity = {
  sourceCommit: 'b'.repeat(40), ciRunId: '46823097998',
  artifactSha256: 'a'.repeat(64), executableSha256: 'c'.repeat(64),
};

function fixture() {
  const names = [
    'startupCrash', 'gracefulExit', 'failedFinalWrite', 'contention',
    'advancing', 'queueEdit', 'pausedSeek', 'restartNormally', 'secondCrash',
  ];
  const cases = Object.fromEntries(names.map((name, index) => {
    const clean = name === 'gracefulExit' || name === 'restartNormally';
    const exitAt = (index + 1) * 10_000;
    const readyAt = exitAt + 120;
    const durable = {
      committedAtMs: exitAt - 150, queueRevision: 8, sessionQueueRevision: 8,
      generation: 5, seekSerial: 3, position: 13, currentEntryId: 'repeat-b',
      repeat: 'all', shuffle: true, volume: 0.5,
      queue: [
        { entryId: 'repeat-a', trackId: 'fixture-track' },
        { entryId: 'repeat-b', trackId: 'fixture-track' },
        { entryId: 'tail', trackId: 'other-track' },
      ],
    };
    return [name, {
      previous: { launchId: `${name}-before`, mode: name === 'restartNormally' ? 'safe' : 'normal', ready: name !== 'startupCrash' },
      exit: {
        atMs: exitAt, kind: clean || name === 'failedFinalWrite' ? 'graceful' : 'abrupt',
        marker: clean ? 'clean' : 'unclean', barrierStartedAtMs: exitAt - 1000,
        finalWrite: clean ? 'committed' : 'failed', restartNormally: name === 'restartNormally',
      },
      launch: { launchId: `${name}-after`, readyAtMs: readyAt, mode: clean ? 'normal' : 'safe', status: 'paused' },
      audio: { consumedFrames: 0, fromMs: readyAt, toMs: readyAt + 3000, explicitPlayMs: null },
      durable, restored: structuredClone(durable),
      change: {
        atMs: exitAt - 300, completedAtMs: exitAt - 200, ackAtMs: exitAt - 100,
        queueRevision: 8, entryId: 'repeat-b', seekSerial: 3, position: 13, status: 'paused',
        queue: structuredClone(durable.queue),
      },
      earlierSample: {
        atMs: exitAt - 500, position: name === 'contention' ? 17 : 14.5,
        entryId: 'repeat-b', seekSerial: 3, generation: 5, status: 'playing',
      },
      sample: {
        atMs: exitAt - 50, position: name === 'contention' ? 17.5 : 15, advancedFrames: 21_600,
        entryId: 'repeat-b', seekSerial: 3, generation: 5, status: 'playing',
      },
      fault: {
        kind: name === 'contention' ? 'sqliteBusy' : 'finalWrite',
        startedAtMs: exitAt - 125, failedAtMs: exitAt - 100, retryAtMs: exitAt - 20,
        attemptedQueueRevision: 8, attemptedPosition: 17.5, heldThroughExit: true,
      },
    }];
  }));
  cases.secondCrash.previous.launchId = cases.restartNormally.launch.launchId;
  return {
    schema: 'burrata.crash-recovery.v1', ...expectedIdentity,
    isolatedProfile: true, privateSink: true, syntheticAudio: true,
    startup: { baselineMs: 420, markerEnabledMs: 430 }, cases,
  };
}

test('accepts ordered duplicate recovery, committed seek, and longer measured contention lag', () => {
  const result = verifyCrashRecovery(fixture(), expectedIdentity);
  assert.deepEqual(result.failures, []);
  assert.deepEqual(result.timings, {
    advancing: { lagSeconds: 2 }, contention: { lagSeconds: 4.5 },
    queueEdit: { acknowledgementMs: 200 }, pausedSeek: { acknowledgementMs: 200 },
    startup: { baselineMs: 420, markerEnabledMs: 430, deltaMs: 10 },
  });
});

test('rejects wrong duplicate, reordered occurrences, and mixed checkpoint revisions', () => {
  const report = fixture();
  report.cases.queueEdit.restored.queue.reverse();
  report.cases.queueEdit.restored.currentEntryId = 'repeat-a';
  report.cases.gracefulExit.restored.sessionQueueRevision++;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, [
    'gracefulExit:invalid_checkpoint', 'queueEdit:restored_queue',
  ]);
});

test('rejects stale advancing samples and seeks acknowledged before commit', () => {
  const report = fixture();
  report.cases.advancing.sample.generation--;
  report.cases.advancing.sample.position = 16.01;
  report.cases.pausedSeek.change.ackAtMs = report.cases.pausedSeek.durable.committedAtMs - 1;
  report.cases.pausedSeek.change.seekSerial--;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, [
    'advancing:advancing_sample', 'advancing:position_advancing', 'advancing:position_loss',
    'pausedSeek:durable_ack', 'pausedSeek:confirmed_seek',
  ]);
});

test('rejects clean marking after failure, missing fault instrumentation, audio, and a broken restart chain', () => {
  const report = fixture();
  report.cases.failedFinalWrite.exit.marker = 'clean';
  report.cases.contention.fault.retryAtMs = null;
  report.cases.startupCrash.audio.consumedFrames = 1;
  report.cases.restartNormally.exit.restartNormally = false;
  report.cases.secondCrash.previous.launchId = 'wrong';
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, [
    'startupCrash:preplay_audio', 'failedFinalWrite:exit_marker',
    'contention:instrumented_retry', 'restartNormally:normal_restart_intent', 'secondCrash:second_crash_chain',
  ]);
});

test('requires startup measurements and every case, and rejects incomplete observations', () => {
  assert.equal(verifyCrashRecovery(null, expectedIdentity).status, 'failed');
  const report = fixture();
  delete report.startup;
  delete report.cases.pausedSeek;
  report.cases.gracefulExit.exit = null;
  const { failures } = verifyCrashRecovery(report, expectedIdentity);
  assert.ok(failures.includes('gracefulExit:exit_barrier'));
  assert.ok(failures.includes('pausedSeek:missing_case'));
  assert.ok(failures.includes('missing_startup_measurement'));
});

test('requires independently supplied source, run, installer artifact, and executable identity', () => {
  for (const [field, wrongValue] of Object.entries({
    sourceCommit: 'd'.repeat(40), ciRunId: '46823097999',
    artifactSha256: 'e'.repeat(64), executableSha256: 'f'.repeat(64),
  })) {
    const report = { ...fixture(), [field]: wrongValue };
    assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, [`identity_mismatch:${field}`]);
  }
  assert.deepEqual(verifyCrashRecovery(fixture()).failures, ['invalid_expected_identity']);
});

test('requires silent coverage through explicit Play or three seconds without Play', () => {
  const report = fixture();
  const { launch, audio } = report.cases.advancing;
  audio.explicitPlayMs = launch.readyAtMs + 4000;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, ['advancing:preplay_audio']);
  audio.toMs = audio.explicitPlayMs;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, []);
  audio.explicitPlayMs = launch.readyAtMs + 1000;
  audio.toMs = audio.explicitPlayMs;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, []);
  audio.explicitPlayMs = null;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, ['advancing:preplay_audio']);
  audio.toMs = launch.readyAtMs + 3000;
  assert.deepEqual(verifyCrashRecovery(report, expectedIdentity).failures, []);
});
