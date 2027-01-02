const fs = require("node:fs");
const vm = require("node:vm");
const assert = require("node:assert/strict");
const ts = require("typescript");

const app = fs.readFileSync("src/App.svelte", "utf8").split('<script lang="ts">')[1].split("</script>")[0];
const ast = ts.createSourceFile("app.ts", app, ts.ScriptTarget.Latest, true);
const names = ["startPreview", "startPreviewInner", "sameNativePlaybackTrack", "sameNativePlaybackQueue", "nativeQueueSelectIdentity", "playQueueIndex", "playArtistTrack", "rememberQueueCandidate", "inspectQueueChapters", "sourceIsAuthoritative", "cancelPendingArtistPlayback", "cancelNaturalQueueRadioContinuation", "artistPlaybackMatchKey", "playbackContextNameFor", "playlistQueueSource"];
const functions = ast.statements.filter(node => ts.isFunctionDeclaration(node) && names.includes(node.name?.text));
assert.equal(functions.length, names.length, "all playback functions were extracted from App.svelte");
const lock = fs.readFileSync("src/lib/source-lock.ts", "utf8").replace(/^import .*;$/gm, "").replace(/export /g, "");
const albumNavigation = ts.createSourceFile("album-navigation.ts", fs.readFileSync("src/lib/album-navigation.ts", "utf8"), ts.ScriptTarget.Latest, true);
const albumHelpers = albumNavigation.statements.filter(node =>
  ts.isFunctionDeclaration(node) && ["record", "exactYouTubeMusicTrack"].includes(node.name?.text));
assert.equal(albumHelpers.length, 2, "the production YouTube Music classifier and its helper were extracted");
const stationIdentity = ts.createSourceFile("radio-song-identity.ts", fs.readFileSync("src/lib/radio-song-identity.ts", "utf8"), ts.ScriptTarget.Latest, true);
const stationHelpers = stationIdentity.statements.filter(node =>
  ts.isFunctionDeclaration(node) && node.name?.text === "isTemporaryStation");
assert.equal(stationHelpers.length, 1, "the production temporary-station check was extracted");
const queuePage = fs.readFileSync("src/lib/queue-page.ts", "utf8").replace(/export /g, "");
const javascript = ts.transpileModule([
  lock, queuePage, ...albumHelpers.map(node => node.getText(albumNavigation).replace(/^export /, "")),
  ...stationHelpers.map(node => node.getText(stationIdentity).replace(/^export /, "")), ...functions.map(node => node.getText(ast)),
].join("\n"), {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.None },
}).outputText;

function deferred() {
  let resolve;
  const promise = new Promise(accept => { resolve = accept; });
  return { promise, resolve };
}

function context() {
  const commands = [];
  const value = {
    commands, console, clearTimeout, setTimeout, AbortController, untrack: read => read(), portablePlaybackSource: () => null, error: "",
    clearPlaybackSkipNotice: () => {}, nativeSnapshot: null, remoteParty: null, playbackLoadSequence: 0,
    resolvingPlayback: false, pendingPlaybackTrack: null, lastRequestedPlaybackTrack: null,
    playbackOperationTrace: () => ({}), playbackRunGeneration: 0,
    cancelRadioIdentification: () => {}, inAndroidApp: () => false, autoTimer: undefined, setAutomationPlaybackOwner: () => {},
    systemPausedTrack: false, queueTracks: [], view: "search", historyItems: [], sorted: [], activeWorkspaceLabel: "Search", collectionId: null, playlistPosition: () => null,
    get queueTotal() { return this.nativeSnapshot?.queueTotal ?? this.nativeSnapshot?.queue?.length ?? this.queueTracks.length; },
    get queueOffset() { return this.nativeSnapshot?.queueOffset ?? 0; },
    queueCandidates: {}, audioSearchTrackIds: new Set(), settings: {}, candidateForQueue: () => null,
    importedAudioCandidate: track => track.provenance?.audioCandidate,
    nativeCommand: async command => commands.push(command), call: async () => {},
    ARTIST_LOCAL_MATCH_WAIT_MS: 125, pendingArtistPlayback: null, artistPlaybackMatchRevision: 0,
    preparedNoLocalArtistMatches: new Map(), queueRadio: { cancel() {} }, preparedRadioKey: "",
    normalizeArtistLookup: value => value.toLowerCase().trim(),
    matchArtistPlaybackSources: async tracks => tracks, selected: null,
    remotePlaylistOrigins: new Map(), rememberRemoteOrigins: known => known,
    playViewOverride: null, capabilities: () => ({}), showsHostHistory: () => false, classicalOnly: false, localPageTotal: 0,
    localPageOptions: () => ({}), historySearchOptions: () => ({}),
  };
  vm.createContext(value);
  vm.runInContext(javascript, value);
  return value;
}

const track = id => ({
  id, provider: "youtube", providerId: id, title: id, artist: "Artist",
  sourceUrl: `https://www.youtube.com/watch?v=${id}`, provenance: {},
});

(async () => {
  {
    const app = context();
    app.call = async () => { throw new Error("playback must not use a separate album-context IPC preflight"); };
    const resourceA = { resourceKey: "album:A", scope: "album" };
    const resourceB = { resourceKey: "album:B", scope: "album" };
    await app.startPreview(track("A"), false, false, [track("A")], 0, 0, null, false, undefined, resourceA);
    await app.startPreview(track("B"), false, false, [track("B")], 0, 0, null, false, undefined, resourceB);
    assert.deepEqual(app.commands.map(command => command.tracks[0].id), ["A", "B"]);
    assert.equal(app.commands[0].loudnessAlbumResource, resourceA);
    assert.equal(app.commands[1].loudnessAlbumResource, resourceB);
  }

  {
    const app = context();
    const first = deferred(), second = deferred();
    app.nativeCommand = command => command.tracks[0].id === "A" ? first.promise : second.promise;
    const playA = app.startPreview(track("A"), false, false, [track("A")], 0);
    assert.equal(app.pendingPlaybackTrack.id, "A");
    const playB = app.startPreview(track("B"), false, false, [track("B")], 0);
    first.resolve();
    await playA;
    assert.equal(app.pendingPlaybackTrack.id, "B");
    second.resolve();
    await playB;
    assert.equal(app.pendingPlaybackTrack, null);
    assert.equal(app.lastRequestedPlaybackTrack.id, "B");
  }

  {
    const app = context();
    const gate = deferred();
    app.matchArtistPlaybackSources = () => gate.promise;
    const oldPlay = app.playArtistTrack(track("A"));
    await app.startPreview(track("B"), false, false, [track("B")], 0);
    gate.resolve([track("A")]);
    await oldPlay;
    assert.deepEqual(app.commands.map(command => command.tracks[0].id), ["B"]);
  }

  {
    const app = context();
    const old = track("X");
    old.provenance = { playbackMode: "source" };
    const refreshed = { ...old, providerId: "catalog-X", isrc: "USAAA2600001", provenance: { playbackMode: "lookup" } };
    assert.equal(app.sameNativePlaybackTrack(old, refreshed), false);
    app.nativeSnapshot = { queue: [old] };
    await app.startPreview(refreshed, false, false, [refreshed], 0);
    assert.equal(app.commands[0].action, "play");
    assert.equal(app.commands[0].tracks[0].isrc, "USAAA2600001");
  }

  {
    const app = context();
    const parent = track("X");
    const candidate = { id: "youtube:X", provider: "youtube", url: parent.sourceUrl, title: "X" };
    parent.provenance = { playbackMode: "lookup", audioCandidate: candidate };
    assert.equal(app.sourceIsAuthoritative(parent), false);
    app.call = async () => ({ ...candidate, chapters: [] });
    await app.inspectQueueChapters(parent);
    assert.equal(app.sourceIsAuthoritative(parent), false);
    await app.startPreview(parent, false, false, [parent], 0);
    assert.equal(app.commands[0].action, "play");
    assert.equal(app.commands[0].candidate, undefined);

    const manuallyPinned = { ...parent, provenance: { ...parent.provenance, userSelectedSource: true } };
    assert.equal(app.sourceIsAuthoritative(manuallyPinned), true);
  }

  {
    const app = context();
    const rows = [track("same"), track("same")];
    app.queueTracks = rows;
    app.nativeSnapshot = { queue: rows, queueRevision: 23, queueEntryIds: ["occurrence-a", "occurrence-b"] };
    app.playQueueIndex(1);
    assert.equal(JSON.stringify(app.commands[0]), JSON.stringify({ action: "select", index: 1, expectedQueueRevision: 23, expectedEntryId: "occurrence-b", trackSelection: true }));
    app.commands.length = 0;
    app.nativeSnapshot.queueEntryIds = ["duplicate-entry", "duplicate-entry"];
    app.playQueueIndex(1);
    assert.equal(app.commands.length, 0, "ambiguous occurrence identity is rejected");
  }

  {
    const app = context();
    const displayed = [track("A"), track("B"), track("C")];
    app.queueTracks = displayed;
    app.nativeSnapshot = { queue: [displayed[0], displayed[2], displayed[1]], queueRevision: 24, queueEntryIds: ["A", "C", "B"] };
    app.playQueueIndex(1);
    assert.equal(app.commands.length, 0, "stale displayed index is rejected");
    assert.match(app.error, /The queue changed/);
  }

  {
    const app = context();
    const row = track("reuse");
    app.nativeSnapshot = { queue: [row] };
    await app.startPreview(row, false, false, [row], 0);
    assert.equal(app.commands.length, 0, "queue reuse without occurrence identity does not fall back to select or replace play");
    assert.match(app.error, /The queue changed/);
  }

  {
    const app = context();
    const row = track("reuse");
    app.nativeSnapshot = { queue: [row], queueRevision: 25, queueEntryIds: ["entry-25"] };
    await app.startPreview(row, false, false, [row], 0);
    assert.equal(JSON.stringify(app.commands[0]), JSON.stringify({ action: "select", index: 0, expectedQueueRevision: 25, expectedEntryId: "entry-25", loudnessAlbumResource: null, trackSelection: true }));
  }

  {
    const app = context();
    const row = track("first-loaded");
    app.view = "library";
    app.sorted = [row];
    app.localPageTotal = 2;
    app.localPageOptions = () => ({ releaseFrom: "1985", releaseTo: "1986-07" });
    app.nativeSnapshot = { queue: [row], queueRevision: 26, queueEntryIds: ["entry-26"] };
    await app.startPreview(row, false, false, app.sorted, 0);
    assert.equal(app.commands.length, 1);
    const [command] = app.commands;
    assert.equal(command.action, "play", "a matching one-song queue cannot stand in for a partial library page");
    assert.deepEqual({ ...command.fromView }, {
      view: "library", startTrackId: row.id, startIndex: 0, releaseFrom: "1985", releaseTo: "1986-07",
    });
  }

  {
    const app = context();
    const row = track("browser-loaded");
    app.view = "library";
    app.sorted = [row];
    app.localPageTotal = 2;
    app.capabilities = () => ({ browserAudio: true });
    app.localPageOptions = () => assert.fail("browser audio must use loaded tracks");
    await app.startPreview(row, false, false, app.sorted, 0);
    assert.equal(app.commands.length, 1);
    const [command] = app.commands;
    assert.equal(command.action, "play");
    assert.equal(command.fromView, undefined);
    assert.deepEqual(command.tracks.map(item => item.id), [row.id]);
  }

  {
    // A station the owner has not saved is named to the engine by its ID and nothing else.
    const app = context();
    const station = { ...track("rb:station"), provider: "radio", providerId: "rb:station", sourceUrl: "", provenance: { temporaryRadio: true } };
    await app.startPreview(station, false, false, [station], 0);
    assert.equal(JSON.stringify(app.commands), JSON.stringify([{ action: "play_directory_radio", stationId: "rb:station" }]));
    // The Android app never falls back to the WebView player.
    app.commands.length = 0;
    app.inAndroidApp = () => true;
    app.capabilities = () => ({ browserAudio: true });
    await app.startPreview(station, false, false, [station], 0);
    assert.equal(app.commands.length, 0);
    assert.match(app.error, /player isn’t ready/);
  }

  console.log("UI playback race, view expansion and queue occurrence regression checks passed.");
})().catch(failure => { console.error(failure); process.exitCode = 1; });
