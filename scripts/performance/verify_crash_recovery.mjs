// Offline verifier for projected crash-safe desktop receipts.
// Times are milliseconds on one harness monotonic clock. Positions are seconds
// relative to the selected occurrence. Capture commit and UI observations separately.
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const cases = [
  'startupCrash', 'gracefulExit', 'failedFinalWrite', 'contention',
  'advancing', 'queueEdit', 'pausedSeek', 'restartNormally', 'secondCrash',
];
const isNumber = value => Number.isFinite(value) && value >= 0;
const isId = value => typeof value === 'string' && value.trim().length > 0;
const near = (a, b, tolerance) => isNumber(a) && isNumber(b) && Math.abs(a - b) <= tolerance;

function validCheckpoint(state) {
  if (!state || !Number.isSafeInteger(state.queueRevision) || state.queueRevision < 0 ||
      state.sessionQueueRevision !== state.queueRevision || !isNumber(state.position) ||
      !Array.isArray(state.queue) || state.queue.length === 0) return false;
  const { queue, currentEntryId, repeat, shuffle, volume } = state;
  return queue.every(entry => isId(entry?.entryId) && isId(entry.trackId)) &&
    new Set(queue.map(entry => entry.entryId)).size === queue.length &&
    queue.some(entry => entry.entryId === currentEntryId) &&
    ['off', 'one', 'all'].includes(repeat) && typeof shuffle === 'boolean' &&
    isNumber(volume) && volume <= 1;
}

function sameQueue(durable, restored) {
  return durable.queueRevision === restored.queueRevision &&
    durable.currentEntryId === restored.currentEntryId &&
    durable.repeat === restored.repeat && durable.shuffle === restored.shuffle &&
    durable.volume === restored.volume && durable.queue.length === restored.queue.length &&
    durable.queue.every((entry, i) => entry.entryId === restored.queue[i].entryId &&
      entry.trackId === restored.queue[i].trackId);
}

const identityFields = {
  sourceCommit: /^[0-9a-f]{40}$/,
  ciRunId: /^[1-9][0-9]*$/,
  artifactSha256: /^[0-9a-f]{64}$/,
  executableSha256: /^[0-9a-f]{64}$/,
};

function validIdentity(value) {
  return Object.entries(identityFields).every(([key, pattern]) =>
    typeof value?.[key] === 'string' && pattern.test(value[key]));
}

export function verifyCrashRecovery(report, expectedIdentity) {
  const failures = [];
  const timings = {};
  for (const name of cases) {
    const assert = (condition, code) => { if (!condition) failures.push(`${name}:${code}`); };
    const receipt = report?.cases?.[name];
    if (!receipt) { assert(false, 'missing_case'); continue; }
    const { previous, exit, launch, durable, restored, audio } = receipt;
    const clean = name === 'gracefulExit' || name === 'restartNormally';
    assert(isId(previous?.launchId) && isId(launch?.launchId) &&
      previous.launchId !== launch.launchId, 'restart_identity');
    assert(isNumber(exit?.atMs) && isNumber(launch?.readyAtMs) &&
      launch.readyAtMs >= exit.atMs, 'restart_order');
    assert(exit?.kind === (clean || name === 'failedFinalWrite' ? 'graceful' : 'abrupt'), 'exit_kind');
    assert(exit?.marker === (clean ? 'clean' : 'unclean'), 'exit_marker');
    assert(launch?.mode === (clean ? 'normal' : 'safe'), 'launch_mode');
    assert(launch?.status === 'paused', 'paused');
    assert(audio?.consumedFrames === 0 && isNumber(audio?.fromMs) && isNumber(audio?.toMs) &&
      isNumber(launch?.readyAtMs) && audio.fromMs >= exit?.atMs && audio.fromMs <= launch.readyAtMs &&
      (audio.explicitPlayMs === null
        ? audio.toMs >= launch.readyAtMs + 3000
        : isNumber(audio.explicitPlayMs) && audio.explicitPlayMs >= launch.readyAtMs &&
          audio.toMs >= audio.explicitPlayMs), 'preplay_audio');

    if (clean || name === 'failedFinalWrite') {
      assert(isNumber(exit?.barrierStartedAtMs) && isNumber(exit?.atMs) &&
        exit.atMs >= exit.barrierStartedAtMs && exit.atMs - exit.barrierStartedAtMs <= 5000 &&
        exit.finalWrite === (clean ? 'committed' : 'failed'), 'exit_barrier');
    }
    assert(previous?.ready === (name !== 'startupCrash'), 'previous_readiness');
    if (name === 'gracefulExit') assert(previous?.mode === 'normal', 'graceful_previous_mode');
    if (name === 'restartNormally') {
      assert(previous?.mode === 'safe' && exit?.restartNormally === true, 'normal_restart_intent');
    }
    if (name === 'secondCrash') {
      assert(previous?.mode === 'normal' && previous?.launchId ===
        report?.cases?.restartNormally?.launch?.launchId &&
        isNumber(report?.cases?.restartNormally?.launch?.readyAtMs) &&
        exit?.atMs >= report.cases.restartNormally.launch.readyAtMs, 'second_crash_chain');
    }

    if (!validCheckpoint(durable) || !validCheckpoint(restored)) {
      assert(false, 'invalid_checkpoint'); continue;
    }
    assert(isNumber(durable.committedAtMs) && durable.committedAtMs <= exit?.atMs, 'commit_order');
    assert(sameQueue(durable, restored), 'restored_queue');
    assert(near(restored.position, durable.position, 0.5), 'restored_commit_position');
    if (clean) assert(durable.committedAtMs >= exit?.barrierStartedAtMs, 'final_commit_order');

    if (name === 'queueEdit' || name === 'pausedSeek') {
      const { change } = receipt;
      assert(isNumber(change?.atMs) && isNumber(change?.ackAtMs) &&
        change.atMs <= durable.committedAtMs && durable.committedAtMs <= change.ackAtMs &&
        change.ackAtMs <= exit?.atMs && change.ackAtMs - change.atMs <= 1000 &&
        change.queueRevision === durable.queueRevision &&
        change.entryId === durable.currentEntryId, 'durable_ack');
      if (isNumber(change?.atMs) && isNumber(change?.ackAtMs)) {
        timings[name] = { acknowledgementMs: change.ackAtMs - change.atMs };
      }
      if (name === 'queueEdit') {
        const ids = durable.queue.filter(entry =>
          entry.trackId === durable.queue.find(item => item.entryId === durable.currentEntryId).trackId);
        const edited = { ...durable, queue: change?.queue };
        assert(ids.length > 1 && ids[0].entryId !== durable.currentEntryId &&
          validCheckpoint(edited) && sameQueue(durable, edited), 'ordered_duplicate_edit');
      } else {
        assert(Number.isSafeInteger(change?.seekSerial) && change.seekSerial > 0 &&
          change.seekSerial === durable.seekSerial && change.status === 'paused' &&
          isNumber(change.completedAtMs) && change.completedAtMs >= change.atMs &&
          change.completedAtMs <= durable.committedAtMs &&
          near(change.position, durable.position, 0.5) && near(change.position, restored.position, 0.5),
        'confirmed_seek');
      }
    }
    if (name === 'advancing' || name === 'contention') {
      const { sample, earlierSample } = receipt;
      assert(isNumber(sample?.atMs) && isNumber(sample?.position) && sample.atMs <= exit?.atMs &&
        sample.atMs >= durable.committedAtMs && exit.atMs - sample.atMs <= 500 &&
        sample.status === 'playing' && sample.entryId === durable.currentEntryId &&
        sample.seekSerial === durable.seekSerial && Number.isSafeInteger(sample.seekSerial) &&
        sample.seekSerial >= 0 && Number.isSafeInteger(sample.generation) && sample.generation >= 0 &&
        sample.generation === durable.generation, 'advancing_sample');
      assert(isNumber(earlierSample?.atMs) && isNumber(earlierSample?.position) &&
        isNumber(sample?.atMs) && earlierSample.atMs < sample.atMs &&
        earlierSample.position < sample.position && earlierSample.status === 'playing' &&
        earlierSample.entryId === sample.entryId && earlierSample.seekSerial === sample.seekSerial &&
        earlierSample.generation === sample.generation && Number.isSafeInteger(sample.advancedFrames) &&
        sample.advancedFrames > 0, 'position_advancing');
      if (isNumber(sample?.position)) {
        const lagSeconds = sample.position - restored.position;
        timings[name] = { lagSeconds };
        assert(lagSeconds >= -0.5 && (name === 'contention' || lagSeconds <= 3), 'position_loss');
      }
    }
    if (name === 'contention' || name === 'failedFinalWrite') {
      const { fault } = receipt;
      assert(fault?.kind === (name === 'contention' ? 'sqliteBusy' : 'finalWrite') &&
        isNumber(fault?.startedAtMs) && isNumber(fault?.failedAtMs) &&
        durable.committedAtMs <= fault.startedAtMs && fault.startedAtMs <= fault.failedAtMs &&
        fault.failedAtMs <= exit?.atMs &&
        Number.isSafeInteger(fault.attemptedQueueRevision) &&
        (fault.attemptedQueueRevision > durable.queueRevision ||
          fault.attemptedQueueRevision === durable.queueRevision &&
          isNumber(fault.attemptedPosition) && Math.abs(fault.attemptedPosition - durable.position) > 0.5),
      'instrumented_write_failure');
      if (name === 'contention') {
        assert(isNumber(fault?.retryAtMs) && fault.retryAtMs > fault.failedAtMs &&
          fault.retryAtMs <= exit?.atMs && fault.heldThroughExit === true, 'instrumented_retry');
      } else {
        assert(fault?.failedAtMs >= exit?.barrierStartedAtMs, 'final_write_failure_order');
      }
    }
  }
  if (report?.schema !== 'burrata.crash-recovery.v1' ||
      !validIdentity(report) ||
      report?.isolatedProfile !== true || report?.privateSink !== true ||
      report?.syntheticAudio !== true) failures.unshift('invalid_fixture_identity');
  if (!validIdentity(expectedIdentity)) failures.push('invalid_expected_identity');
  else if (validIdentity(report)) {
    for (const key of Object.keys(identityFields)) {
      if (report[key] !== expectedIdentity[key]) failures.push(`identity_mismatch:${key}`);
    }
  }
  const { baselineMs, markerEnabledMs } = report?.startup ?? {};
  if (!(isNumber(baselineMs) && baselineMs > 0 && isNumber(markerEnabledMs) && markerEnabledMs > 0)) {
    failures.push('missing_startup_measurement');
  } else {
    timings.startup = { baselineMs, markerEnabledMs, deltaMs: markerEnabledMs - baselineMs };
  }
  return { status: failures.length ? 'failed' : 'passed', failures, timings };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    if (process.argv.length !== 4) {
      throw new Error('Usage: node verify_crash_recovery.mjs <report.json> <expected-identity.json>');
    }
    const report = JSON.parse(readFileSync(process.argv[2], 'utf8'));
    const expected = JSON.parse(readFileSync(process.argv[3], 'utf8'));
    const result = verifyCrashRecovery(report, expected);
    console.log(JSON.stringify(result, null, 2));
    if (result.status !== 'passed') process.exitCode = 1;
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
