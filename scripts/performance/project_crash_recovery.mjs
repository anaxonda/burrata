// Project existing offline observations into the verifier's receipt shape.
// An installed receipt supplies the independently verified identity. A collector
// must attach the installer digest before passing it here (Dev projections omit it).
const id = value => typeof value === 'string' && value.length <= 200 && value.trim().length > 0;
const number = value => Number.isFinite(value) && value >= 0;
const count = value => Number.isSafeInteger(value) && value >= 0;
const flag = value => typeof value === 'boolean';
const oneOf = (...values) => value => values.includes(value);
const sha = pattern => value => typeof value === 'string' && pattern.test(value);
const identity = {
  sourceCommit: sha(/^[0-9a-f]{40}$/),
  sourceRunId: sha(/^[1-9][0-9]{0,19}$/),
  installerSha256: sha(/^[0-9a-f]{64}$/),
  binarySha256: sha(/^[0-9a-f]{64}$/),
};
const entries = value => Array.isArray(value) && value.length > 0 && value.length <= 200 &&
  value.every(row => id(row?.entryId) && id(row.trackId));
const mode = oneOf('safe', 'normal');
const status = oneOf('paused', 'idle', 'ended', 'playing', 'failed', 'buffering', 'resolving');
const checkpoint = {
  queueRevision: count, sessionQueueRevision: count, currentEntryId: id,
  queue: entries, position: number, repeat: oneOf('off', 'one', 'all'),
  shuffle: flag, volume: value => number(value) && value <= 1,
};
const playback = { entryId: id, generation: count, seekSerial: count, position: number,
  atMs: number, status };
const fields = {
  previous: { launchId: id, mode, ready: flag },
  exit: { atMs: number, kind: oneOf('graceful', 'abrupt'), marker: oneOf('clean', 'unclean') },
  launch: { launchId: id, readyAtMs: number, mode, status },
  durable: { ...checkpoint, committedAtMs: number },
  restored: checkpoint,
  audio: { fromMs: number, toMs: number, consumedFrames: count,
    explicitPlayMs: value => value === null || number(value) },
  earlierSample: playback,
  sample: { ...playback, advancedFrames: count },
  change: { atMs: number, ackAtMs: number, queueRevision: count, entryId: id },
  fault: { kind: oneOf('sqliteBusy', 'finalWrite'), startedAtMs: number,
    failedAtMs: number, attemptedQueueRevision: count },
};
const scenarios = {
  startupCrash: {},
  gracefulExit: { exit: { barrierStartedAtMs: number, finalWrite: oneOf('committed', 'failed') } },
  failedFinalWrite: { exit: { barrierStartedAtMs: number, finalWrite: oneOf('committed', 'failed') }, fault: {} },
  contention: { earlierSample: {}, sample: {}, durable: { generation: count, seekSerial: count },
    fault: { retryAtMs: number, heldThroughExit: flag } },
  advancing: { earlierSample: {}, sample: {}, durable: { generation: count, seekSerial: count } },
  queueEdit: { change: { queue: entries } },
  pausedSeek: { change: { completedAtMs: number, seekSerial: count, position: number, status },
    durable: { seekSerial: count } },
  restartNormally: { exit: { barrierStartedAtMs: number, finalWrite: oneOf('committed', 'failed'), restartNormally: flag } },
  secondCrash: {},
};

function project(value, shape, path, missing) {
  const result = {};
  for (const [key, valid] of Object.entries(shape)) {
    const item = value?.[key];
    if (!valid(item)) missing.push(`${path}.${key}`);
    else result[key] = valid === entries ? item.map(({ entryId, trackId }) => ({ entryId, trackId })) : item;
  }
  return result;
}

function aliases(prefix) {
  const values = new Map();
  return value => {
    if (!values.has(value)) values.set(value, `${prefix}-${values.size + 1}`);
    return values.get(value);
  };
}

function aliasObservation(observation, launch, entry, track) {
  if (observation.launchId !== undefined) observation.launchId = launch(observation.launchId);
  if (observation.entryId !== undefined) observation.entryId = entry(observation.entryId);
  if (observation.currentEntryId !== undefined) observation.currentEntryId = entry(observation.currentEntryId);
  for (const item of observation.queue ?? []) {
    item.entryId = entry(item.entryId);
    item.trackId = track(item.trackId);
  }
}

function verifierIdentity({ sourceCommit, sourceRunId, installerSha256, binarySha256 }) {
  return Object.fromEntries(Object.entries({
    sourceCommit, ciRunId: sourceRunId, artifactSha256: installerSha256, executableSha256: binarySha256,
  }).filter(([, value]) => value !== undefined));
}

export function projectCrashRecovery(capture, installedReceipt) {
  const missing = [];
  const expected = project(installedReceipt, identity, 'installed', missing);
  if (installedReceipt?.schemaVersion !== 1 || installedReceipt.platform !== 'linux' ||
      installedReceipt.status !== 'passed' || installedReceipt.kind !== undefined ||
      installedReceipt.checks?.nativeAudio?.sampled !== true ||
      installedReceipt.checks?.queueUndo?.observedBranch !== 'C' ||
      !number(installedReceipt.checks?.startupTiming?.launchToInteractiveMs)) {
    missing.push('installed.qualification');
  }
  const observed = project(capture, identity, 'capture', missing);
  for (const key of Object.keys(identity)) {
    if (observed[key] !== expected[key]) missing.push(`capture.identity_mismatch:${key}`);
  }
  const report = {
    schema: 'burrata.crash-recovery.v1',
    ...verifierIdentity(observed),
    ...project(capture, { isolatedProfile: flag, privateSink: flag, syntheticAudio: flag }, 'capture', missing),
    startup: project(capture?.startup, { baselineMs: number, markerEnabledMs: number }, 'startup', missing),
    cases: {},
  };
  const launch = aliases('launch');
  const entry = aliases('entry');
  const track = aliases('track');
  const common = ['previous', 'exit', 'launch', 'durable', 'restored', 'audio'];
  for (const [name, extras] of Object.entries(scenarios)) {
    const events = capture?.cases?.[name];
    if (!Array.isArray(events) || events.length > 32) { missing.push(name); continue; }
    const result = {};
    for (const type of new Set([...common, ...Object.keys(extras)])) {
      const matches = events.filter(row => row?.type === type);
      const path = `${name}.${type}`;
      if (matches.length !== 1) { missing.push(path); continue; }
      const { value } = matches[0];
      result[type] = project(value, { ...fields[type], ...extras[type] }, path, missing);
      aliasObservation(result[type], launch, entry, track);
      if (type === 'fault' && number(value?.attemptedPosition)) {
        result[type].attemptedPosition = value.attemptedPosition;
      }
    }
    if (result.fault && result.durable?.queueRevision !== undefined &&
        result.fault.attemptedQueueRevision === result.durable.queueRevision &&
        result.fault.attemptedPosition === undefined) missing.push(`${name}.fault.attemptedPosition`);
    report.cases[name] = result;
  }
  return {
    status: missing.length ? 'inconclusive' : 'ready',
    missing,
    expectedIdentity: verifierIdentity(expected),
    report,
  };
}
