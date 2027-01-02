// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
const { callMock } = vi.hoisted(() => ({ callMock: vi.fn() }));
vi.mock("./lib/api", () => ({ call: callMock, desktop: () => true, supports: () => true }));
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PlayingInfo from "./PlayingInfo.svelte";
import PlayingInfoArtworkTestHost from "./PlayingInfoArtworkTestHost.svelte";
import type { Track } from "./lib/types";
import { webDevice } from "./lib/web-device.svelte";
// @ts-expect-error Exercise parent prop updates with Svelte's reactive proxy.
import { proxy } from "../node_modules/svelte/src/internal/client/proxy.js";

const radioTrack: Track = {
  id: "radio:station-1", provider: "internet-radio", providerId: "station-1", title: "Custom Jazz",
  artist: "Internet radio", sourceUrl: "https://station.example/about", favorite: false,
  provenance: { sourceKind: "radio", stationId: "station-1", radioStreamUrl: "https://stream.example/live.mp3", apiKey: "example-implementation-secret", rawResponse: { token: "hidden" } },
};
let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; callMock.mockReset(); });

function render(track: Track, extra: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PlayingInfo, { target, props: {
    track, onClose: vi.fn(), onArtist: vi.fn(), onDownload: vi.fn(), onPlaylist: vi.fn(), ...extra,
  } as never });
  destroy = () => unmount(instance);
  return target;
}
async function settle() { for (let i = 0; i < 6; i++) await Promise.resolve(); await tick(); }
async function moreTrackActions(target: HTMLElement) {
  const trigger = target.querySelector<HTMLButtonElement>('.playing-info [aria-label="More track actions"]')!;
  trigger.focus();
  trigger.click();
  await settle();
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  return target.querySelector<HTMLDialogElement>("dialog.track-info-menu")!;
}

it.each([
  ["Jingo (Extended Version)", "(4:58)", 298, undefined],
  ["Plastico (Bugz In The Attic Remix)", "(6:90)", 450, undefined],
  ["(I'm Sick) I've Been Infected Wit House Musick (Remix)",
    "I'm Sick I've Been Infected Wit House Musick [DJ Tai Vocal Remix] (8:14)", 494, "DJ Tai Vocal Remix"],
])("displays the canonical title for %s and a separate mix label when needed", async (title, version, durationSeconds, expected) => {
  const target = render({ ...radioTrack, provider: "traxsource", sourceUrl: "", provenance: {}, title, version, durationSeconds });
  await settle();
  expect(target.querySelector("h2")?.textContent).toBe(title);
  expect(target.querySelector(".track-version")?.textContent).toBe(expected);
});

it("has no artist section for a video whose artist is only its uploader", async () => {
  const video: Track = { ...radioTrack, id: "youtube:abcdefghijk", provider: "youtube", providerId: "abcdefghijk", title: "Winter Song", artist: "uploader1969" };
  const loadArtist = vi.fn(async () => null);
  const uploaded = render({ ...video, provenance: { artistSource: "uploader", channelName: "uploader1969" } }, { loadArtist });
  await settle();
  expect(uploaded.textContent).not.toContain("About the artist");
  expect(loadArtist).not.toHaveBeenCalled();
  destroy!();
  const topic = render({ ...video, artist: "Some Singer", provenance: { channelName: "Some Singer - Topic" } }, { loadArtist });
  await settle();
  expect(topic.textContent).toContain("About the artist");
});

it("shows why a source page did not open without the error class", async () => {
  callMock.mockRejectedValue(new Error("No browser is installed"));
  const target = render({ ...radioTrack, provider: "traxsource", sourceUrl: "https://www.traxsource.com/track/15124845/song", provenance: {} });
  await settle();
  const link = [...target.querySelectorAll<HTMLElement>("dd a, dd button")].find(node => /traxsource/i.test(node.textContent ?? ""))!;
  link.click(); await settle();
  expect(target.textContent).toContain("source: No browser is installed");
});

describe("PlayingInfo metadata source", () => {
  const listing = "https://www.traxsource.com/track/15124845/pasilda-essed-extended-remix";
  const track: Track = {
    ...radioTrack, id: "traxsource:15124845", provider: "traxsource", providerId: "15124845",
    title: "Pasilda", artist: "Afro Medusa, Essed", sourceUrl: listing,
    provenance: { importMetadata: { artistUrls: ["https://www.traxsource.com/artist/1920/afro-medusa"] } },
  };
  const recording = {
    provider: "musicbrainz", id: "recording-1", title: "Pasilda", artist: "Afro Medusa", version: null,
    firstReleaseDate: null, durationSeconds: null, isrcs: [], genres: [], sourceUrl: "", releases: [], recordingArtist: null,
  };
  const loadRecording = async () => ({
    resolution: "unresolved", recording: null, candidates: [{ recording, identity: "text_suggestion" }],
  });
  const summaries = (target: HTMLElement) => Array.from(target.querySelectorAll("summary"), node => node.textContent);
  const metadataRow = (target: HTMLElement) => Array.from(target.querySelectorAll("dl > div"))
    .find(row => row.querySelector("dt")?.textContent === "Metadata source")!.querySelector("dd")!;

  it("opens the original listing from the docked panel and omits the two expandable sections", async () => {
    const audioUrl = "https://www.youtube.com/watch?v=AbCdEf123_-";
    const target = render(track, {
      docked: true, loadRecording, contextLookupConfigured: true,
      candidate: { id: "youtube:video123", provider: "youtube", url: audioUrl, title: "Resolved audio", formats: [] },
    });
    await settle();
    const link = metadataRow(target).querySelector("a")!;
    expect(link.textContent).toBe("Traxsource ↗︎");
    expect(link.getAttribute("href")).toBe(listing);
    expect(target.querySelector(`a[href="${audioUrl}"]`)?.textContent).toBe("Resolved audio ↗︎");
    expect(summaries(target)).not.toContain("Imported source information");
    expect(summaries(target)).not.toContain("Possible catalog recordings (1)");
    expect(target.querySelector('button[aria-label^="Ask AI"]')).not.toBeNull();
    callMock.mockClear();
    link.click();
    expect(callMock).toHaveBeenCalledExactlyOnceWith("open_external_url", { url: listing });
  });

  it("keeps the attribution as text when the original URL belongs to another provider", async () => {
    const target = render({ ...track, sourceUrl: "https://www.youtube.com/watch?v=AbCdEf123_-" }, { docked: true });
    await settle();
    expect(metadataRow(target).textContent?.trim()).toBe("Traxsource");
    expect(metadataRow(target).querySelector("a")).toBeNull();
  });

  it("retains source details and catalog suggestions in the expanded view", async () => {
    const target = render(track, { loadRecording });
    await settle();
    expect(summaries(target)).toEqual(expect.arrayContaining(["Imported source information", "Possible catalog recordings (1)"]));
  });
});

describe("PlayingInfo internet-radio links", () => {
  it("shows the station name as the Source row link without a separate station line", async () => {
    const target = render(radioTrack); await settle();
    const sourceRow = Array.from(target.querySelectorAll("dl > div")).find(row => row.querySelector("dt")?.textContent === "Source")!;
    const sourceLink = sourceRow.querySelector<HTMLAnchorElement>("a")!;
    expect(sourceLink.textContent).toBe("Custom Jazz ↗︎");
    expect(sourceLink.getAttribute("href")).toBe("https://station.example/about");
    expect(sourceLink.getAttribute("rel")).toBe("noopener noreferrer");
    expect(target.querySelector(".station-info")).toBeNull();
    expect(target.textContent).not.toContain("example-implementation-secret");
    expect(target.textContent).not.toContain("rawResponse");
    expect(callMock).not.toHaveBeenCalled();
  });

  it("prefers the supplied station URL, then provenance, then the track source", async () => {
    const cases = [
      { props: { stationUrl: "https://supplied.example/home", stationName: "Provided Station" }, provenance: {}, expected: "https://supplied.example/home", label: "Provided Station ↗︎" },
      { props: { stationUrl: "javascript:alert(1)" }, provenance: { radioStationUrl: "https://provenance.example/home" }, expected: "https://provenance.example/home" },
      { props: {}, provenance: {}, expected: "https://station.example/about" },
    ];
    for (const item of cases) {
      const target = render({ ...radioTrack, provenance: { ...(radioTrack.provenance as Record<string, unknown>), ...item.provenance } }, item.props);
      await settle();
      const sourceLink = Array.from(target.querySelectorAll("dl > div")).find(row => row.querySelector("dt")?.textContent === "Source")?.querySelector("a");
      expect(sourceLink?.getAttribute("href")).toBe(item.expected);
      if (item.label) expect(sourceLink?.textContent).toBe(item.label);
      destroy?.(); destroy = undefined; document.body.innerHTML = "";
    }
  });

  it("does not render or open unsafe stream and station URLs", async () => {
    const track = { ...radioTrack, sourceUrl: "javascript:alert(1)", provenance: { sourceKind: "radio", radioStreamUrl: "file:///etc/passwd" } };
    const target = render(track); await settle();
    expect(target.querySelector(".station-info")).toBeNull();
    expect(Array.from(target.querySelectorAll("dl > div")).find(row => row.querySelector("dt")?.textContent === "Source")).toBeUndefined();
    expect(callMock).not.toHaveBeenCalled();
  });

  it("copies only the public station page and gives accessible status feedback", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const target = render(radioTrack); await settle();
    const copy = target.querySelector<HTMLButtonElement>('button[aria-label="Copy station page link"]')!;
    expect(copy).toBeTruthy();
    copy.click(); await settle();
    expect(writeText).toHaveBeenCalledWith("https://station.example/about");
    expect(writeText).not.toHaveBeenCalledWith("https://stream.example/live.mp3");
    expect(target.querySelector('[role="status"]')?.textContent).toBe("Source link copied.");
  });

  it("copies the resolved YouTube audio candidate rather than its Spotify catalog source", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const spotifyTrack: Track = { ...radioTrack, id: "spotify:track:1", provider: "spotify", sourceUrl: "https://open.spotify.com/track/track123", title: "Resolved song", provenance: {} };
    const candidate = { id: "youtube:video123", provider: "youtube", url: "https://www.youtube.com/watch?v=AbCdEf123_-", title: "Resolved YouTube upload", formats: [], permission: "allowed", confidence: "high", score: 1, reasons: [], official: false };
    const target = render(spotifyTrack, { candidate }); await settle();
    const audioRow = Array.from(target.querySelectorAll("dl > div")).find(row => row.querySelector("dt")?.textContent === "Audio source")!;
    audioRow.querySelector<HTMLButtonElement>('button[aria-label="Copy audio source link"]')!.click(); await settle();
    expect(writeText).toHaveBeenCalledWith("https://www.youtube.com/watch?v=AbCdEf123_-");
    expect(writeText).not.toHaveBeenCalledWith("https://open.spotify.com/track/track123");
    expect([...target.querySelectorAll("dt")].some(label => label.textContent === "Source")).toBe(false);
  });

  it("does not expose a signed playback URL through the copy action", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const target = render({ ...radioTrack, provenance: { ...(radioTrack.provenance as Record<string, unknown>), radioStationUrl: "https://station.example/page?token=secret" } }); await settle();
    expect(target.querySelector('button[aria-label="Copy station page link"]')).toBeNull();
    expect(writeText).not.toHaveBeenCalled();
  });

  it("reports clipboard failures", async () => {
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: vi.fn().mockRejectedValue(new Error("blocked")) } });
    const target = render(radioTrack); await settle();
    target.querySelector<HTMLButtonElement>('button[aria-label="Copy station page link"]')!.click(); await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toBe("Could not copy the source link.");
  });
});

describe("PlayingInfo AI context targets", () => {
  it("forwards the active playback context targets into recording information", async () => {
    const parent: Track = { ...radioTrack, id: "mix:one", provider: "youtube", title: "DJ Mix", artist: "DJ", sourceUrl: "https://youtube.com/watch?v=AbCdEf123_-", provenance: {} };
    const active: Track = { ...parent, id: "chapter:one", provider: "local", title: "Detected song", artist: "Singer", playbackRange: { parentTrackId: parent.id, chapterId: "chapter-1", sourceUrl: parent.sourceUrl!, startTime: 30, endTime: 210, parentTitle: parent.title } };
    const contextTargets = [{ track: active, label: "Detected song", targetKind: "song" as const }, { track: parent, label: "Full set", targetKind: "set" as const }];
    const target = render(parent, {
      contextLookupConfigured: true,
      contextTargets,
      loadRecording: async () => ({ resolution: "unresolved", recording: null, candidates: [] }),
    });
    await settle();
    const action = target.querySelector<HTMLButtonElement>(".context-action");
    expect(action?.textContent).toBe("Ask AI");
    expect(action?.getAttribute("aria-label")).toContain("Detected song");
  });
});

describe("PlayingInfo compact metadata", () => {
  it("separates catalog provenance from the selected audio provider", async () => {
    const target = render({ ...radioTrack, provider: "catalog", provenance: { catalogProvider: "musicbrainz" } }, {
      candidate: { id: "yt-one", provider: "youtube", title: "Selected upload", url: "https://youtube.com/watch?v=one", formats: [], reasons: [] },
    }); await settle();
    const details = target.querySelector("dl")?.textContent;
    expect(details).toContain("Metadata sourceMusicBrainz");
    expect(details).toContain("Audio providerYouTube");
    const audioSource = target.querySelector('dl a[href="https://youtube.com/watch?v=one"]') as HTMLAnchorElement;
    expect(audioSource?.textContent).toContain("Selected upload");
    expect(target.querySelectorAll("dl a")).toHaveLength(1);
    expect(target.querySelector('.actions a[aria-label*="Selected upload"]')).toBeNull();
    expect(target.querySelector('.actions button')?.textContent).not.toContain("youtube source");
    audioSource.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    await settle();
    expect(callMock).toHaveBeenCalledWith("open_external_url", { url: "https://youtube.com/watch?v=one" });
    expect(details).not.toContain("Catalogcatalog");
  });

  it("does not invent provenance for a generic catalog entry", async () => {
    const target = render({ ...radioTrack, provider: "catalog", provenance: {} }); await settle();
    expect(target.querySelector("dl")?.textContent).not.toContain("Metadata source");
    expect(target.querySelector("dl")?.textContent).not.toContain("Catalogcatalog");
  });

  it("shows a tempo alternative only for the current non-manual analysis", async () => {
    const provenance = { bpmAnalysis: { bpm: 60.2, relatedTempoAlternativeBpm: 120 } };
    const target = render({...radioTrack, bpm: 60.2, provenance}); await settle();
    expect(target.textContent).toContain("60.2 BPM · estimated · alternative 120 BPM");
  });

  it("shows estimated BPM and key without changing or overriding saved track metadata", async () => {
    const empty = render({ ...radioTrack, bpm: undefined, key: undefined }, {
      analysisEstimate: { bpm: { bpm: 118 }, key: { key: "A minor" } },
      analysisStatus: "complete",
    }); await settle();
    const rows = [...empty.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(rows).toContain("Tempo118 BPM · estimated from audio");
    expect(rows).toContain("KeyA minor · estimated from audio");

    destroy?.(); destroy = undefined;
    const saved = render({ ...radioTrack, bpm: 94, key: "G minor" }, {
      analysisEstimate: { bpm: { bpm: 118 }, key: { key: "A minor" } },
      analysisStatus: "complete",
    }); await settle();
    const savedRows = [...saved.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(savedRows).toContain("Tempo94 BPM");
    expect(savedRows).toContain("KeyG minor");
    expect(savedRows.some(row => row.includes("118 BPM") || row.includes("A minor"))).toBe(false);
  });

  it("explains missing estimates while audio analysis is in progress or complete without one", async () => {
    const running = render({ ...radioTrack, bpm: undefined, key: undefined }, { analysisStatus: "running" }); await settle();
    const runningRows = [...running.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(runningRows).toContain("TempoAnalyzing this audio for BPM and key…");
    expect(runningRows).toContain("KeyAnalyzing this audio for BPM and key…");
    destroy?.(); destroy = undefined;
    const complete = render({ ...radioTrack, bpm: undefined, key: undefined }, { analysisStatus: "complete" }); await settle();
    expect(complete.querySelector("dl")?.textContent).toContain("No estimate was detected for this audio.");
  });

  it("shows a missing key explicitly and distinguishes failed analysis from running work", async () => {
    const missing = render({ ...radioTrack, key: undefined }); await settle();
    expect(missing.querySelector("dl")?.textContent).toContain("KeyNot analyzed");
    destroy?.(); destroy = undefined; document.body.innerHTML = "";
    const failed = render({ ...radioTrack, key: undefined }, { analysisStatus: "Full waveform analysis is unavailable for this stream." });
    await settle();
    expect(failed.querySelector("dl")?.textContent).toContain("KeyAudio analysis is unavailable for this source.");
    expect(failed.querySelector("dl")?.textContent).not.toContain("Analyzing this audio");
  });

  it("does not label a manual value using stale analysis", async () => {
    const target = render({...radioTrack, bpm: 124, key: "Gm", provenance: {
      manualFields: {bpm: true}, bpmAnalysis: {bpm: 124, relatedTempoAlternativeBpm: 62}, keyAnalysis: {key: "Am"},
    }}); await settle();
    expect(target.textContent).not.toContain("estimated");
    expect(target.textContent).not.toContain("alternative");
  });

  it("shows approximate live BPM separately from the catalog tempo", async () => {
    const target = render({ ...radioTrack, bpm: 96, provenance: {} }, { liveBpm: {
      generation: 5, seekSerial: 2, trackId: radioTrack.id, bpm: 128.4, confidence: 0.78,
      relatedTempoAlternativeBpm: 64.2, windowSeconds: 8,
    } }); await settle();
    expect(target.querySelector(".live-bpm")?.textContent).toContain("Live BPM128 BPM");
    expect(target.querySelector(".live-bpm")?.textContent).not.toContain("rhythm strength");
    expect(target.querySelector(".live-bpm")?.textContent).not.toContain("%");
    const rows = [...target.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(rows).toContain("Tempo96 BPM");
    expect(rows.find(row => row.includes("Live BPM"))).toContain("128");
    expect(rows.find(row => row.startsWith("Tempo"))).not.toContain("128.4 BPM");
  });

  it("shows a provisional live key separately from saved key metadata", async () => {
    const target = render({ ...radioTrack, key: "C", provenance: {} }, { liveKey: {
      generation: 5, seekSerial: 2, trackId: radioTrack.id, key: "Am", profileFit: .34,
      profileMargin: .08, windowSeconds: 10,
    } }); await settle();
    const rows = [...target.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(rows).toContain("KeyC");
    expect(rows.find(row => row.includes("Live key"))).toContain("Am · recent window");
    expect(target.querySelector('[title*="does not change saved track metadata"]')).not.toBeNull();
  });

  it("replaces the live key with the key of the whole song", async () => {
    const liveKey = { generation: 5, seekSerial: 2, trackId: radioTrack.id, key: "Bm", profileFit: .34, profileMargin: .08, windowSeconds: 10 };
    const target = render({ ...radioTrack, key: undefined }, { liveKey, liveKeyStatus: "estimating", analysisEstimate: { bpm: null, key: { key: "Gbm" } } });
    await settle();
    const rows = [...target.querySelectorAll("dl > div")].map(row => row.textContent ?? "");
    expect(rows).toContain("KeyGbm · estimated from audio");
    expect(rows.some(row => /Live key|Last key/.test(row))).toBe(false);
  });

  it("keeps the last measurement and its time separate from the saved tempo pair", async () => {
    const target = render({ ...radioTrack, bpm: 146 }, {
      pair: { bpm: 146, other: 73 }, liveBpmStatus: "paused",
      lastLiveBpm: { value: 110, measuredAt: "2026-10-27T09:00:00Z", positionSeconds: 125 },
    });
    await settle();
    expect(target.textContent).toContain("146 / 73 BPM");
    expect(target.querySelector(".live-bpm dd")?.textContent).toMatch(/^110 BPM.*around 2:05/);
  });

  it("shows accepted last-measured BPM and key as compact fallbacks without live placeholders", async () => {
    const target = render(radioTrack, {
      liveBpmStatus: "warming",
      lastLiveBpm: { value: 123, measuredAt: "2026-10-27T09:00:00Z", positionSeconds: 125.8 },
      lastLiveKey: { value: "Am", measuredAt: "2026-10-27T09:00:00Z", positionSeconds: 126 },
    });
    await settle();
    const rows = [...target.querySelectorAll("dl > div")];
    const bpm = rows.find(row => row.querySelector("dt")?.textContent === "Last BPM");
    const key = rows.find(row => row.querySelector("dt")?.textContent === "Last key");
    expect(bpm?.textContent).toContain("123 BPM");
    expect(bpm?.textContent).toContain("Last measured");
    expect(bpm?.textContent).toContain("around 2:05");
    expect(key?.textContent).toContain("Am");
    expect(key?.textContent).toContain("Last measured");
    expect(target.textContent).not.toContain("KeyNot analyzed");
    expect(target.textContent).not.toContain("Listening for audio");
  });

  it("shows source view and play counts, including zero, without fetching metadata", async () => {
    const candidate = {
      id: "candidate-1", provider: "youtube", url: "https://youtube.com/watch?v=one", title: "A video",
      formats: [], permission: "unknown", confidence: "high", score: 1, reasons: [], official: false,
      sourceMetadata: { remoteCatalog: { viewCount: 0, playCount: 1_250 } },
    };
    const target = render({ ...radioTrack, provider: "youtube", provenance: { remoteCatalog: { views: 92, plays: 0 } } }, { candidate }); await settle();
    expect(target.querySelector("dl")?.textContent).toContain("Views0");
    expect(target.querySelector("dl")?.textContent).toContain("Source plays1,250");
    expect(callMock).not.toHaveBeenCalled();
  });

  it("shows actual local play history, status, and only existing playlist memberships", async () => {
    const onHistoryOccurrence = vi.fn(), onPlaylistMembership = vi.fn();
    const target = render({ ...radioTrack, localPath: "/stale/path/track.flac", localAvailability: "available", provenance: { remoteCatalog: { playCount: 12 } } }, {
      trackLibrarySummary: {
        trackId: radioTrack.id,
        playCount: 2,
        playedAt: ["2026-10-26T19:10:00Z", "2026-10-24T08:30:00Z"],
        playedOccurrences: [
          { sessionId: "history-session-1", playedAt: "2026-10-26T19:10:00Z" },
          { sessionId: "history-session-2", playedAt: "2026-10-24T08:30:00Z" },
        ],
        playlists: [{ id: "playlist-1", name: "Evening set" }],
        inLibrary: true,
        downloaded: false,
      },
      onHistoryOccurrence, onPlaylistMembership,
    });
    await settle();
    const activity = target.querySelector('[aria-label="Library and listening activity"]')!;
    expect(activity.textContent).not.toContain("Not in library");
    expect(activity.querySelector("dt")?.textContent).not.toBe("Library");
    expect(activity.textContent).not.toContain("Not downloaded");
    expect(activity.textContent).toContain("Plays2");
    expect(activity.textContent).toContain("In playlists");
    expect(activity.textContent).toContain("Evening set");
    expect(target.querySelector('[aria-label="Downloaded and available on this device"]')).toBeNull();
    const disclosure = activity.querySelector<HTMLDetailsElement>("details.plays-disclosure")!;
    expect(disclosure.open).toBe(false);
    const summary = disclosure.querySelector<HTMLElement>("summary")!;
    expect(summary.textContent).toContain("Plays2");
    expect(summary.querySelector(".plays-chevron")?.getAttribute("aria-hidden")).toBe("true");
    summary.click();
    expect(disclosure.open).toBe(true);
    expect(disclosure.querySelector(".played-history-body")?.textContent).toContain("Successful starts recorded in playback history");
    expect(disclosure.querySelector(".played-dates-note")?.textContent).toContain("newest first");
    expect([...disclosure.querySelectorAll("time")].map(time => time.dateTime)).toEqual([
      "2026-10-26T19:10:00Z", "2026-10-24T08:30:00Z",
    ]);
    disclosure.querySelector<HTMLButtonElement>(".history-occurrence")!.click();
    expect(onHistoryOccurrence).toHaveBeenCalledWith("history-session-1");
    activity.querySelector<HTMLButtonElement>(".playlist-membership-link")!.click();
    expect(onPlaylistMembership).toHaveBeenCalledWith("playlist-1", radioTrack.id);
    const sourcePlays = [...target.querySelectorAll("dl > div")].find(row => row.querySelector("dt")?.textContent === "Source plays");
    expect(sourcePlays?.textContent).toContain("12");
  });

  it("shows an actual zero play count without inventing dates or empty playlist membership", async () => {
    const target = render(radioTrack, {
      trackLibrarySummary: {
        trackId: radioTrack.id,
        playCount: 0,
        playedAt: [],
        playlists: [],
        inLibrary: true,
        downloaded: true,
      },
    });
    await settle();
    const activity = target.querySelector('[aria-label="Library and listening activity"]')!;
    expect(activity.textContent).toContain("LibraryIn library");
    expect(activity.textContent).toContain("DownloadedAvailable on this device");
    expect(activity.textContent).toContain("Plays0");
    const disclosure = activity.querySelector<HTMLDetailsElement>("details.plays-disclosure")!;
    expect(disclosure.open).toBe(false);
    expect(disclosure.querySelector("summary")?.textContent).toContain("Plays0");
    expect(disclosure.querySelector(".played-dates-note")?.textContent).toContain("No play dates are available");
    expect(activity.querySelector(".playlist-membership")).toBeNull();
  });

  it("keeps duplicate play timestamps separately navigable by stable session ID", async () => {
    const onHistoryOccurrence = vi.fn();
    const target = render(radioTrack, {
      trackLibrarySummary: {
        trackId: radioTrack.id,
        playCount: 2,
        playedAt: ["2026-10-26T19:10:00Z", "2026-10-26T19:10:00Z"],
        playedOccurrences: [
          { sessionId: "same-time-a", playedAt: "2026-10-26T19:10:00Z" },
          { sessionId: "same-time-b", playedAt: "2026-10-26T19:10:00Z" },
        ],
        playlists: [], inLibrary: true, downloaded: false,
      },
      onHistoryOccurrence,
    });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".history-occurrence")];
    expect(buttons).toHaveLength(2);
    buttons[0].click(); buttons[1].click();
    expect(onHistoryOccurrence.mock.calls).toEqual([["same-time-a"], ["same-time-b"]]);
  });

  it("discloses when the date list is limited to the most recent plays", async () => {
    const playedAt = Array.from({ length: 100 }, (_, index) => new Date(Date.UTC(2026, 9, 27, 12 - index)).toISOString());
    const target = render(radioTrack, {
      trackLibrarySummary: {
        trackId: radioTrack.id,
        playCount: 147,
        playedAt,
        playedAtHasMore: true,
        playlists: [],
        inLibrary: false,
        downloaded: false,
      },
    });
    await settle();
    const disclosure = target.querySelector<HTMLDetailsElement>("details.plays-disclosure")!;
    expect(disclosure.open).toBe(false);
    expect(disclosure.querySelector("summary")?.textContent).toContain("Plays147");
    expect(disclosure.querySelector(".played-dates-note")?.textContent).toContain("Showing the 100 most recent of 147 recorded plays, newest first.");
    expect(disclosure.querySelectorAll("time")).toHaveLength(100);
    expect(target.querySelector(".playlist-membership")).toBeNull();
  });

  it("does not show a summary for a different track or invent zero while details are loading", async () => {
    const target = render(radioTrack, {
      trackLibrarySummaryLoading: true,
      trackLibrarySummary: {
        trackId: "other-track",
        playCount: 9,
        playedAt: ["2026-10-26T19:10:00Z"],
        playlists: [{ id: "playlist-1", name: "Other set" }],
        inLibrary: true,
        downloaded: true,
      },
    });
    await settle();
    expect(target.textContent).toContain("Loading listening and library details…");
    expect(target.textContent).not.toContain("Plays");
    expect(target.textContent).not.toContain("Other set");
  });

  it("does not fall back to possibly stale downloaded metadata after the real status request fails", async () => {
    const target = render({ ...radioTrack, localPath: "/old/path/track.flac", localAvailability: "available" }, {
      trackLibrarySummaryRequested: true,
    });
    await settle();
    expect(target.querySelector('[aria-label="Library and listening activity"]')).toBeNull();
    expect(target.querySelector('[aria-label="Downloaded and available on this device"]')).toBeNull();
  });

  it("shows a useful fallback when artist and album metadata are missing", async () => {
    const target = render({ ...radioTrack, title: "Untitled recording", artist: "", album: undefined });
    await settle();
    expect(target.querySelector(".unknown-artist")?.textContent).toBe("Artist unknown");
    expect(target.querySelector(".album")).toBeNull();
    expect(target.querySelector("h2")?.textContent).toContain("Untitled recording");
  });

  it("preserves the full long album title on its narrow track information link", async () => {
    const album = "An Extremely Long Album Name With A Continuous TitlePartThatMustWrapAtNarrowWidths";
    const onAlbum = vi.fn();
    const target = render({ ...radioTrack, album }, { onAlbum });
    await settle();
    const link = target.querySelector<HTMLButtonElement>(".album-link")!;
    expect(link.textContent).toBe(album);
    expect(link.closest(".hero-copy")).not.toBeNull();
    expect(link.classList.contains("entity-link")).toBe(true);
    expect(target.querySelector(".hero-copy .artist-link")?.classList.contains("entity-link")).toBe(true);
    link.click();
    expect(onAlbum).toHaveBeenCalledOnce();
  });

  it("keeps one download action and removes the duplicate quality-upgrade action", async () => {
    const onDownload = vi.fn();
    const target = render(radioTrack, { onDownload }); await settle();
    const menu = await moreTrackActions(target);
    expect(target.querySelectorAll(".download")).toHaveLength(1);
    expect(target.textContent).not.toContain("Find higher-quality download");
    const download = menu.querySelector<HTMLButtonElement>(".download")!;
    download.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    download.click();
    await settle();
    expect(onDownload).toHaveBeenCalledOnce();
    expect(menu.isConnected).toBe(false);
    expect(document.activeElement?.getAttribute("aria-label")).toBe("More track actions");
  });

  it("keeps the chapter origin alongside a real album in Track info", async () => {
    const target = render({ ...radioTrack, provider: "chapter", album: "Own album",
      provenance: { chapter: { parentTrackId: "youtube:video", parentTitle: "Live set" } } });
    await settle();
    expect(target.querySelector(".album")?.textContent).toBe("Own album");
    expect(target.querySelector(".chapter-link")?.textContent).toBe("from Live set");
  });

  it("groups missing downloads, hides Use this file, and offers recovery actions", async () => {
    const asset = { id: "asset-1", recordingId: radioTrack.id, path: "/music/radio.flac", hash: "h", sourceCodec: "flac", finalCodec: "FLAC", processing: "complete", track: radioTrack, presence: "missing" };
    const duplicate = { ...asset, id: "asset-2", path: "/music/radio (2).flac" };
    const onLocateFile = vi.fn(), onRedownloadFile = vi.fn(), onRemoveFileRecord = vi.fn();
    const target = render(radioTrack, {
      availableFiles: [asset, duplicate], verifyFilePresence: true, onPreferredFile: vi.fn(),
      onLocateFile, onRedownloadFile, onRemoveFileRecord,
    });
    await settle();
    const section = target.querySelector('[aria-label="Previously downloaded files"]')!;
    expect(target.querySelector('[aria-label="Files on this device"]')).toBeNull();
    expect(section.querySelectorAll("article")).toHaveLength(1);
    expect(section.textContent).not.toContain("Use this file");
    for (const label of ["Locate", "Re-download", "Remove record"]) {
      [...section.querySelectorAll("button")].find(button => button.textContent?.trim() === label)!.click();
    }
    expect(onLocateFile).toHaveBeenCalledWith(asset.id);
    expect(onRedownloadFile).toHaveBeenCalledOnce();
    expect(onRemoveFileRecord).toHaveBeenCalledWith(asset.id);
  });

  it("shows the available on-device files and disables selection for the current one", async () => {
    const asset = { id: "asset-1", recordingId: radioTrack.id, path: "/music/radio.flac", hash: "h", sourceCodec: "flac", finalCodec: "FLAC", finalBitrate: 900, processing: "complete", track: radioTrack };
    const onPreferredFile = vi.fn();
    const target = render(radioTrack, { asset, availableFiles: [asset], preferredAssetId: asset.id, onPreferredFile }); await settle();
    expect(target.textContent).toContain("On this device");
    expect(target.textContent).toContain("radio.flac");
    const current = target.querySelector<HTMLButtonElement>('.file-actions button[aria-current="true"]');
    expect(current?.textContent).toBe("Current");
    expect(current?.disabled).toBe(true);
    current?.click();
    expect(onPreferredFile).not.toHaveBeenCalled();
  });
});

describe("saved track detections in inactive track information", () => {
  it("shows saved observations without controls for the current playback resource", async () => {
    const onToggle = vi.fn();
    const onMarkersToggle = vi.fn();
    const target = render({ ...radioTrack, id: "inactive-mix", provider: "youtube", providerId: "mix-video" }, {
      trackDetectionView: { resourceKey: "opaque", enabled: true, observations: [{
        title: "Detected song", artist: "Detected artist", detectedAtSeconds: 42,
        capturedStartSeconds: 35, capturedEndSeconds: 55, observedAt: "2026-10-28T00:00:00Z",
      }] },
      trackDetectionAvailable: false,
      onTrackDetectionToggle: onToggle,
      trackDetectionMarkersEnabled: true,
      onTrackDetectionMarkersToggle: onMarkersToggle,
    }); await settle();
    expect(target.textContent).toContain("Detected song");
    expect(target.querySelector('.detected-tracks input[type="checkbox"]')).toBeNull();
    expect(target.querySelector(".detection-markers-toggle")).toBeNull();
    expect(target.querySelector('dl a[href="https://station.example/about"]')?.textContent).toContain("Custom Jazz");
    expect(target.querySelector('.detected-tracks .detection-time')).not.toBeNull();
    expect(onToggle).not.toHaveBeenCalled();
    expect(onMarkersToggle).not.toHaveBeenCalled();
  });

  it("forwards the global marker preference in active track information", async () => {
    const onMarkersToggle = vi.fn();
    const target = render({ ...radioTrack, provider: "youtube", providerId: "active-mix" }, {
      trackDetectionAvailable: true,
      trackDetectionMarkersEnabled: true,
      onTrackDetectionMarkersToggle: onMarkersToggle,
    }); await settle();
    const checkbox = target.querySelector<HTMLInputElement>(".detection-markers-toggle input")!;
    expect(checkbox.checked).toBe(true);
    checkbox.click();
    expect(onMarkersToggle).toHaveBeenCalledWith(false);
  });
});

describe("PlayingInfo automatic recording verification", () => {
  it("hides loudness playback details when normalization is Off", async () => {
    const track = { ...radioTrack, provider: "local", localPath: "/music/song.flac" };
    const target = render(track, {
      loudnessStatus: { mode: "off", status: "off", appliedGainDb: 0 },
    });
    await settle();
    expect(target.querySelector('[aria-label="Loudness normalization playback details"]')).toBeNull();

    destroy?.(); destroy = undefined;
    const otherTrack = render(track, { loudnessMode: "off", loudnessStatus: null });
    await settle();
    expect(otherTrack.querySelector('[aria-label="Loudness normalization playback details"]')).toBeNull();
  });

  it("keeps internal matching methods out of track details", async () => {
    const spotifyId = "1234567890123456789012";
    const target = render({ ...radioTrack, provider:"spotify", providerId:spotifyId,
      sourceUrl:`https://open.spotify.com/track/${spotifyId}`,
      provenance:{recordingContext:{albumId:"abcdefghijklmnopqrstuv"}} });
    await settle();
    expect(target.querySelector(".identity-check")).toBeNull();
    expect(target.querySelector('input[type="radio"]')).toBeNull();
    expect(target.textContent).not.toMatch(/Verification method|Verify recording|MusicBrainz recording URL|UUID/);
    expect(callMock).not.toHaveBeenCalledWith("prepare_spotify_recording_crosswalk",expect.anything());
  });

  it("shows measured, estimated and not-yet-measured stream loudness even when normalization is off", async () => {
    const measured = render(radioTrack, { loudnessMode: "off", loudnessStatus: { mode: "off", status: "off", appliedGainDb: 0, stream: { state: "measured", lufs: -9.84, truePeakDbtp: -0.4 } } });
    await settle();
    expect(measured.querySelector('[aria-label="Stream loudness"]')?.textContent).toBe("Loudness: measured \u22129.8 LUFS");
    const estimated = render(radioTrack, { loudnessMode: "track", loudnessStatus: { mode: "track", status: "applied", appliedGainDb: -3, stream: { state: "estimated", lufs: -10, estimateOrigin: "YouTube" } } });
    await settle();
    expect(estimated.querySelector('[aria-label="Stream loudness"]')?.textContent).toBe("Loudness: estimated from YouTube (about \u221210.0 LUFS)");
    const unknown = render(radioTrack, { loudnessMode: "track", loudnessStatus: { mode: "track", status: "unavailable", appliedGainDb: 0, stream: { state: "notYetMeasured" } } });
    await settle();
    expect(unknown.querySelector('[aria-label="Stream loudness"]')?.textContent).toBe("Loudness: not yet measured");
    const local = render(radioTrack, { loudnessStatus: null });
    await settle();
    expect(local.querySelector('[aria-label="Stream loudness"]')).toBeNull();
  });

  it("shows applied loudness source, analysis progress, cancel, and a local track action", async () => {
    const onAnalyzeLoudness = vi.fn();
    const onCancelLoudnessAnalysis = vi.fn();
    const target = render({ ...radioTrack, provider: "local", localPath: "/music/song.flac" }, {
      loudnessStatus: { mode: "track", status: "applied", appliedGainDb: -2.4, measurementSource: "ReplayGain track tag" },
      loudnessAnalysisJob: { jobId: "job-1", status: "running", total: 2, completed: 1, error: null },
      pendingLoudnessAnalysisCount: 2, onAnalyzeLoudness, onCancelLoudnessAnalysis,
    });
    await settle();
    const panel = target.querySelector('[aria-label="Loudness normalization playback details"]')!;
    expect(panel.textContent).toContain("Applied · -2.4 dB · ReplayGain track tag");
    expect(panel.textContent).toContain("Analyzing 1 of 2 selected tracks");
    expect(panel.querySelector("progress")?.value).toBe(1);
    panel.querySelector<HTMLButtonElement>("button")!.click();
    [...panel.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes("Cancel loudness analysis"))!.click();
    expect(onAnalyzeLoudness).toHaveBeenCalledTimes(1);
    expect(onCancelLoudnessAnalysis).toHaveBeenCalledTimes(1);
  });
});

describe("PlayingInfo cached asset artwork recovery", () => {
  it("requests the asset fallback once, renders the display URL without changing track metadata, and ignores a stale image error", async () => {
    const track: Track = {
      ...radioTrack,
      id: "asset-artwork-track",
      title: "Cached Cover",
      artworkUrl: "asset://localhost/%2Fown%2Fartwork%2F" + "a".repeat(64) + ".jpg",
    };
    const originalTrack = JSON.stringify(track);
    const onArtworkError = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PlayingInfoArtworkTestHost, {
      target,
      props: { initialTrack: track, onArtworkError },
    }) as unknown as {
      setArtworkDisplayUrl: (value: string) => void;
      currentTrack: () => Track;
    };
    destroy = () => unmount(instance);
    await settle();

    const failedImage = target.querySelector<HTMLImageElement>(".track-hero img")!;
    failedImage.dispatchEvent(new Event("error"));
    await settle();
    expect(onArtworkError).toHaveBeenCalledTimes(1);
    expect(onArtworkError).toHaveBeenCalledWith(track, track.artworkUrl);
    expect(target.querySelector(".cover-placeholder")).not.toBeNull();

    const displayUrl = "data:image/jpeg;base64,/9j/AA==";
    instance.setArtworkDisplayUrl(displayUrl);
    await settle();
    expect(target.querySelector(".cover-placeholder")).toBeNull();
    expect(target.querySelector<HTMLImageElement>(".track-hero img")?.getAttribute("src")).toBe(displayUrl);
    expect(JSON.stringify(instance.currentTrack())).toBe(originalTrack);
    expect(failedImage.isConnected).toBe(false);
    failedImage.dispatchEvent(new Event("error"));
    await settle();
    expect(onArtworkError).toHaveBeenCalledTimes(1);
  });
  it.each(["", "https://img.example.test/gone.jpg"])("shows the cover the player looked up when the song has none that loads (%j)", async (artworkUrl) => {
    const target = document.createElement("div");
    document.body.append(target);
    const fallbackArtworkUrl = "https://img.example.test/found.jpg";
    const instance = mount(PlayingInfoArtworkTestHost, {
      target,
      props: { initialTrack: { ...radioTrack, artworkUrl }, onArtworkError: vi.fn(), fallbackArtworkUrl },
    });
    destroy = () => unmount(instance);
    await settle();
    const cover = () => target.querySelector<HTMLImageElement>(".track-hero > img");
    if (artworkUrl) {
      expect(cover()?.getAttribute("src")).toBe(artworkUrl);
      cover()!.dispatchEvent(new Event("error"));
      await settle();
    }
    expect(cover()?.getAttribute("src")).toBe(fallbackArtworkUrl);
    cover()!.dispatchEvent(new Event("error"));
    await settle();
    expect(target.querySelector(".cover-placeholder")).not.toBeNull();
  });
  it.each([
    ["disabled", "Disabled · enable"], ["unsupported", "no supported Web Audio PCM route"],
    ["paused", "Paused"], ["warming", "Listening for audio…"],
    ["insufficient", "No live BPM reading yet"], ["waiting", "Waiting for the current playback buffer"],
    ["unavailable", "temporarily unavailable"],
  ])("explains live BPM state %s without inventing an estimate", async (status, message) => {
    const target = render({...radioTrack, bpm:96}, {liveBpmStatus:status}); await settle();
    expect(target.querySelector(".live-bpm")?.textContent).toContain(message);
    expect(target.querySelector(".live-bpm")?.textContent).not.toContain("96 BPM");
  });


  it.each([
    ["paused", "Paused"],
    ["warming", "Listening for audio…"],
    ["estimating", "Estimating key…"],
    ["insufficient", "No confident key estimate yet"],
    ["waiting", "Waiting for enough audio…"],
    ["unavailable", "Live key estimate temporarily unavailable"],
    ["unsupported", "Live key is unavailable for this audio route"],
  ])("explains live key state %s when no confident key is available", async (status, message) => {
    const target = render({ ...radioTrack, key: undefined }, { liveBpmStatus: status }); await settle();
    const row = [...target.querySelectorAll("dl > div")].find(item => item.textContent?.includes("Live key"));
    expect(row?.textContent).toContain(message);
    expect(row?.textContent).not.toMatch(/\b(?:C|Am|Gm|F#m)\b/);
  });

  it("reports an unresolved live key when BPM exists without a key estimate", async () => {
    const target = render({ ...radioTrack, key: undefined }, {
      liveBpm: { generation: 5, seekSerial: 2, trackId: radioTrack.id, bpm: 128.4, confidence: .78, windowSeconds: 8 },
      liveBpmStatus: "estimating",
    }); await settle();
    const row = [...target.querySelectorAll("dl > div")].find(item => item.textContent?.includes("Live key"));
    expect(row?.textContent).toContain("No confident key estimate yet");
    expect(row?.textContent).not.toContain("Estimating BPM");
  });

  it("does not send someone without playback settings there to switch live BPM on", async () => {
    const without = render(radioTrack, { liveBpmStatus: "disabled", playbackSettings: false }); await settle();
    expect(without.textContent).not.toContain("enable in Settings");
    const owner = render(radioTrack, { liveBpmStatus: "disabled" }); await settle();
    expect(owner.textContent).toContain("enable in Settings");
  });

  it("hides disabled live-key status and rejects a stale key from another track", async () => {
    const disabled = render({ ...radioTrack, key: undefined }, { liveBpmStatus: "disabled" }); await settle();
    expect([...disabled.querySelectorAll("dl > div")].some(item => item.textContent?.includes("Live key"))).toBe(false);
    destroy?.(); destroy = undefined; document.body.innerHTML = "";
    const otherTrackId = "local:other-track";
    const stale = render({ ...radioTrack, id: otherTrackId, key: undefined }, { liveKey: {
      generation: 5, seekSerial: 2, trackId: radioTrack.id, key: "Am", profileFit: .34, profileMargin: .08, windowSeconds: 10,
    }, liveBpmStatus: "estimating" }); await settle();
    expect([...stale.querySelectorAll("dl > div")].some(item => item.textContent?.includes("Live key"))).toBe(false);
  });

  it("gives live BPM and live key their own status", async () => {
    const rows = (target: Element) => [...target.querySelectorAll("dl > div")].map(item => item.textContent ?? "");
    const bpmOnly = render({ ...radioTrack, key: undefined }, { liveBpmStatus: "warming", liveKeyStatus: "disabled" }); await settle();
    expect(rows(bpmOnly).some(row => row.startsWith("Live key"))).toBe(false);
    destroy?.(); destroy = undefined; document.body.innerHTML = "";
    const keyOnly = render({ ...radioTrack, key: undefined }, { liveBpmStatus: "disabled", liveKeyStatus: "warming" }); await settle();
    expect(rows(keyOnly).some(row => row === "Live keyListening for audio…")).toBe(true);
  });

  it("shows the bounded live BPM observer failure reason", async () => {
    const reason = "AudioWorklet is unavailable and ScriptProcessor could not start.";
    const target = render({ ...radioTrack, bpm: 96 }, { liveBpmStatus: "unsupported", liveBpmStatusReason: reason });
    await settle();
    const row = target.querySelector(".live-bpm");
    expect(row?.textContent).toContain(reason);
    expect(row?.getAttribute("title")).toBe(reason);
  });

});


describe("PlayingInfo detected source points", () => {
  it("only offers seek points inside the currently playing excerpt", async () => {
    const onSeek = vi.fn();
    const track: Track = { ...radioTrack, provider: "youtube", provenance: {}, durationSeconds: 10,
      playbackRange: { parentTrackId: "mix-parent", chapterId: "excerpt", sourceUrl: "https://youtube.com/watch?v=fixture",
        startTime: 100, endTime: 110, parentTitle: "Mix", parentDurationSeconds: 400 } };
    const observation = (title: string, detectedAtSeconds: number) => ({ title, artist: "Artist", detectedAtSeconds,
      capturedStartSeconds: detectedAtSeconds - 1, capturedEndSeconds: detectedAtSeconds + 1, observedAt: "2026-10-27T00:00:00Z" });
    const target = render(track, { trackDetectionAvailable: true, onTrackDetectionSeek: onSeek,
      trackDetectionView: { resourceKey: "a".repeat(64), enabled: false,
        observations: [observation("Before excerpt", 6), observation("Inside excerpt", 106), observation("After excerpt", 306)] } });
    await settle();
    const points = target.querySelectorAll<HTMLButtonElement>(".detection-time");
    expect(points).toHaveLength(1);
    expect(target.querySelector(".detection-copy")?.textContent).toContain("Inside excerpt");
    points[0]!.click();
    expect(onSeek).toHaveBeenCalledWith(106);
  });
});

it("shows the selected music video runtime", async () => {
  const target = render({ ...radioTrack, provider: "youtube", provenance: {}, title: "De Tu Casa a la Mía" }, { musicVideoVersion: "music video version · 4:34" });
  await settle();
  expect(target.querySelector(".track-version")?.textContent).toBe("music video version · 4:34");
});

describe("PlayingInfo video description", () => {
  const video: Track = { id: "yt-1", provider: "youtube", providerId: "FixtureA_01", title: "Video song", artist: "Artist", sourceUrl: "", favorite: false, provenance: { youtubeDescription: "Credits\nhttps://example.test/credits" } };

  it("shows a description the song already carries without asking for it", async () => {
    const target = render(video);
    await settle();
    const section = target.querySelector<HTMLElement>(".video-description-info");
    expect(section?.matches("section.information-section.compact")).toBe(true);
    expect(section?.querySelector("h2")?.textContent).toBe("Video description");
    expect(section?.querySelector("p")?.textContent).toBe("Credits\nhttps://example.test/credits");
    expect(section?.querySelector("a")?.href).toBe("https://example.test/credits");
    expect(section?.querySelector("button")).toBeNull();
    expect(callMock).not.toHaveBeenCalled();
  });

  it("folds overflowing credits with the shared section controls and preserves timestamps and links", async () => {
    const height = vi.spyOn(Element.prototype, "scrollHeight", "get").mockReturnValue(240);
    try {
      const target = render({ ...video, provenance: { youtubeDescription: "0:00 Intro\n1:20 Song\nCredits\nArtist\nhttps://example.test/credits" } });
      await settle();
      const fold = target.querySelector(".video-description-info")!;
      const toggle = fold.querySelector<HTMLButtonElement>("button.subtle")!;
      expect(toggle.textContent).toBe("Show more");
      expect(fold.querySelector("p.clamped")).not.toBeNull();
      toggle.click(); await settle();
      expect(toggle.textContent).toBe("Show less");
      expect(fold.querySelector("p.clamped")).toBeNull();
      expect(fold.textContent).toContain("1:20 Song");
      expect(fold.querySelector<HTMLAnchorElement>("a.biography-link")?.href).toBe("https://example.test/credits");
      toggle.click(); await settle();
      expect(fold.querySelector("p.clamped")).not.toBeNull();
    } finally { height.mockRestore(); }
  });

  async function open(target: HTMLElement) {
    const fold = target.querySelector<HTMLElement>(".video-description-info")!;
    fold.querySelector("button")!.click(); await settle();
    return fold;
  }
  const descriptionCalls = () => callMock.mock.calls.filter(([command]) => command === "load_youtube_video_description");
  const asGuest = (searchOnline: boolean) => {
    webDevice.active = { player: {} as never, http: {} as never, guest: true };
    webDevice.me = { kind: "guest", permissions: { library: { mode: "none" }, searchOnline } as never };
  };
  afterEach(() => { webDevice.me = null; webDevice.active = null; });

  it.each([["host", "FixtureHost"], ["guest", "FixtureGues"]])("is not requested until opened, then once per video (%s)", async (who, providerId) => {
    if (who === "guest") asGuest(true);
    callMock.mockResolvedValue({ kind: "available", text: "Recorded in one take" });
    let target = render({ ...video, providerId, provenance: {} });
    await settle();
    const fold = target.querySelector<HTMLDetailsElement>(".video-description-info")!;
    expect(fold.querySelector("button")?.textContent).toBe("Show more");
    expect(descriptionCalls()).toHaveLength(0);
    await open(target);
    expect(descriptionCalls()).toEqual([["load_youtube_video_description", { videoId: providerId, requestId: expect.any(String) }]]);
    expect(fold.textContent).toContain("Recorded in one take");
    destroy?.(); document.body.innerHTML = "";
    target = render({ ...video, providerId, provenance: {} });
    expect((await open(target)).textContent).toContain("Recorded in one take");
    expect(descriptionCalls()).toHaveLength(1);
  });

  it("says when it is loading, missing or failed, and tries again", async () => {
    let answer!: (value: unknown) => void;
    callMock.mockImplementationOnce(() => new Promise(resolve => { answer = resolve; }));
    const fold = await open(render({ ...video, providerId: "FixtureFail", provenance: {} }));
    expect(fold.textContent).toContain("Loading the description…");
    callMock.mockRejectedValueOnce(new Error("yt-dlp exited with 1"));
    answer({ kind: "timeout" }); await settle();
    expect(fold.textContent).toContain("The description could not be loaded.");
    fold.querySelector("button")!.click(); await settle();
    expect(fold.textContent).not.toContain("yt-dlp");
    callMock.mockResolvedValueOnce({ kind: "missing" });
    fold.querySelector("button")!.click(); await settle();
    expect(fold.textContent).toContain("This video has no description.");
    expect(descriptionCalls()).toHaveLength(3);
  });

  it("cancels the read when the song changes and leaves the next one closed", async () => {
    callMock.mockImplementation(() => new Promise(() => {}));
    const props = proxy({ track: { ...video, providerId: "FixtureOne1", provenance: {} }, onClose: vi.fn(), onArtist: vi.fn(), onDownload: vi.fn(), onPlaylist: vi.fn() });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(PlayingInfo, { target, props } as never);
    destroy = () => unmount(instance);
    await settle(); await open(target);
    const { requestId } = descriptionCalls()[0]![1] as { requestId: string };
    props.track = { ...video, providerId: "FixtureTwo2", provenance: {} }; await settle();
    expect(callMock).toHaveBeenCalledWith("cancel_remote_read", { requestId });
    expect(target.querySelector(".video-description-info button")?.textContent).toBe("Show more");
    expect(descriptionCalls()).toHaveLength(1);
  });

  it("is not offered to a guest who may not search online, nor for an invalid id", async () => {
    asGuest(false);
    expect(render({ ...video, providerId: "FixtureShut", provenance: {} }).querySelector(".video-description-info")).toBeNull();
    destroy?.(); webDevice.active = null; webDevice.me = null;
    expect(render({ ...video, providerId: "short", provenance: {} }).querySelector(".video-description-info")).toBeNull();
  });
});

describe("PlayingInfo library copy", () => {
  const video: Track = { ...radioTrack, id: "youtube:abc", provider: "youtube", providerId: "abc", title: "Mary", artist: "Big Thief", provenance: {} };
  it("names the library copy and offers to play the video instead", async () => {
    const onPlayOriginal = vi.fn();
    const target = render(video, { libraryCopy: { kind: "jellyfin", codec: "FLAC", lossless: true, text: "Playing your Jellyfin copy · FLAC", canPlayOriginal: true }, onPlayOriginal });
    await settle();
    expect(target.querySelector('[data-testid="library-copy-note"]')?.textContent).toContain("your Jellyfin copy · FLAC");
    const button = target.querySelector<HTMLButtonElement>('[data-testid="play-original-instead"]')!;
    expect(button.textContent).toBe("Play the video instead");
    button.click();
    expect(onPlayOriginal).toHaveBeenCalledOnce();
  });
  it("shows nothing when no library copy is playing", async () => {
    const target = render(video);
    await settle();
    expect(target.querySelector('[data-testid="library-copy-note"]')).toBeNull();
  });
});

it("says NOW PLAYING only for the track in the player", async () => {
  const track: Track = { id: "t", provider: "local", title: "Song", artist: "Artist", sourceUrl: "" } as Track;
  const other = render(track, { current: false });
  await tick();
  expect(other.querySelector("header .eyebrow")).toBeNull();
  destroy?.(); destroy = undefined;
  const playing = render(track);
  await tick();
  expect(playing.querySelector("header .eyebrow")?.textContent).toBe("NOW PLAYING");
});

describe("PlayingInfo for a browser guest", () => {
  const buttons = (target: HTMLElement) => Array.from(target.querySelectorAll(".actions button"), button => button.textContent?.trim());
  afterEach(() => { webDevice.me = null; webDevice.active = null; });
  it("shows both beat levels without a correction button", async () => {
    webDevice.active = { player: {} as never, http: {} as never, guest: true };
    const target = render(radioTrack, { analysisEstimate: { bpm: { bpm: 73 } },
      pair: { bpm: 73, other: 146 }, onUseTempo: vi.fn() });
    await settle();
    expect(target.querySelector("dl")?.textContent).toContain("73 / 146 BPM");
    expect(target.querySelector('[aria-label="Use 146 BPM"]')).toBeNull();
  });
  it("offers only what the host allows, as the song's menu does", async () => {
    webDevice.active = { player: {} as never, http: {} as never, guest: true };
    // Nothing is known about the guest's permissions yet: nothing is offered.
    const target = render({ ...radioTrack, localPath: "owner.file" }, { onPlay: vi.fn(), onRadio: vi.fn(),
      onFavorite: vi.fn(), onLiveVersions: vi.fn(), onIdentifyRadio: vi.fn(), onOpenMpv: vi.fn() });
    await settle();
    expect(buttons(target)).toEqual([]);
    expect(target.querySelector('[aria-label="More track actions"]')).toBeNull();
  });
  it("keeps frequent owner actions at hand and opens secondary actions on demand", async () => {
    const onLiveVersions = vi.fn(), onFavorite = vi.fn();
    const target = render(radioTrack, { onPlay: vi.fn(), onFavorite, onLiveVersions, onRadio: vi.fn(),
      onIdentifyRadio: vi.fn(), onMoreInfo: vi.fn(), onOpenMpv: vi.fn() });
    await settle();
    // Docked desktop and phone Now Playing both hide the panel header.
    expect(target.querySelector('.track-hero [aria-label="More track actions"]')).not.toBeNull();
    expect(buttons(target)).toEqual(["Play", "", "Add to playlist"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Add to Liked Songs"]')!.click();
    expect(onFavorite).toHaveBeenCalledOnce();
    expect(target.querySelector("dialog.track-info-menu")).toBeNull();
    const menu = await moreTrackActions(target);
    const actions = Array.from(menu.querySelectorAll<HTMLButtonElement>(":scope > button"));
    expect(actions.map(button => button.textContent?.trim())).toEqual([
      "Start song radio", "Find live versions", "Identify song", "Search for more info", "Open in mpv", "Download",
    ]);
    actions[1].click();
    await settle();
    expect(onLiveVersions).toHaveBeenCalledOnce();
    expect(menu.isConnected).toBe(false);
  });
  it("hands its track actions to the host instead of showing its own menu", async () => {
    const onLiveVersions = vi.fn(), onMenuItems = vi.fn();
    const target = render(radioTrack, { onLiveVersions, onRadio: vi.fn(), onMenuItems });
    await settle();
    expect(target.querySelector('[aria-label="More track actions"]')).toBeNull();
    const items = onMenuItems.mock.lastCall![0] as { id: string; onSelect: () => void }[];
    expect(items.map(item => item.id)).toEqual(["songRadio", "liveVersions", "downloadTrack"]);
    items[1]!.onSelect();
    expect(onLiveVersions).toHaveBeenCalledOnce();
  });
  it("keeps cancellation visible while identifying a song", async () => {
    const cancel = vi.fn();
    const target = render(radioTrack, { identifyingRadio: true, onIdentifyRadio: vi.fn(),
      onCancelIdentifyRadio: cancel, identifyProgress: 2.7 });
    await settle();
    const progress = target.querySelector<HTMLButtonElement>(".identify-progress")!;
    expect(progress.textContent).toContain("Cancel capture · 2 / 8 s");
    progress.click();
    expect(cancel).toHaveBeenCalledOnce();
    expect((await moreTrackActions(target)).textContent).not.toContain("Identify song");
  });
  it("closes an open menu when its track changes or sharing permission disappears", async () => {
    const props = proxy({ track: radioTrack, onClose: vi.fn(), onArtist: vi.fn(), onDownload: vi.fn(), onPlaylist: vi.fn() });
    const instance = mount(PlayingInfo, { target: document.body, props: props as never });
    destroy = () => unmount(instance);
    await settle();
    const first = await moreTrackActions(document.body);
    props.track = { ...radioTrack, id: "different-station" };
    await settle();
    expect(first.isConnected).toBe(false);
    const next = await moreTrackActions(document.body);
    webDevice.active = { player: {} as never, http: {} as never, guest: true };
    await settle();
    expect(next.isConnected).toBe(false);
    expect(props.onDownload).not.toHaveBeenCalled();
  });
});

it("names the album playlist a song plays from and can refuse it", async () => {
  const onOpenPlaylistOrigin = vi.fn(), onRejectMatch = vi.fn(async () => {});
  const candidate = { id: "youtube:abcdefghijk", provider: "youtube", url: "https://www.youtube.com/watch?v=abcdefghijk", title: "A1 vinyl", formats: [],
    sourceMetadata: { albumSongSource: { kind: "playlist", id: "PLabcdefghijkl", title: "Green LP" } } };
  const target = render({ ...radioTrack, id: "musicbrainz:1", provider: "musicbrainz", sourceUrl: "", provenance: {} }, { candidate, onOpenPlaylistOrigin, onRejectMatch });
  await settle();
  const click = (text: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(node => node.textContent?.trim() === text)!.click();
  // The same row as for a match by AI.
  expect(target.querySelector('[data-testid="match-note"]')?.textContent).toContain("Matched by album, not verified");
  click("YouTube playlist: Green LP");
  expect(onOpenPlaylistOrigin).toHaveBeenCalledWith({ kind: "remote", provider: "youtube", url: "https://www.youtube.com/playlist?list=PLabcdefghijkl" });
  click("Not the right song"); await settle();
  expect(onRejectMatch).toHaveBeenCalledOnce();
});

it("marks a source the AI chose and lets the listener reject it", async () => {
  const song: Track = { ...radioTrack, id: "spotify:1", provider: "spotify", title: "Blue Paper Boat", artist: "Han Seo-Bin", provenance: {} };
  const candidate = { id: "youtube:aaaaaaaaaaa", provider: "youtube", url: "https://www.youtube.com/watch?v=aaaaaaaaaaa", title: "파란 종이배", formats: [], sourceMetadata: { aiMatched: true, playbackOnly: true } };
  const onRejectMatch = vi.fn();
  const target = render(song, { candidate, onRejectMatch });
  await settle();
  expect(target.querySelector('a.playlist-membership-link')?.getAttribute("href")).toBe(candidate.url);
  expect(target.querySelector('[data-testid="match-note"]')?.textContent).toContain("Matched by AI");
  target.querySelector<HTMLButtonElement>('[data-testid="reject-match"]')!.click();
  expect(onRejectMatch).toHaveBeenCalledOnce();
  destroy!();
  const verified = render(song, { candidate: { ...candidate, sourceMetadata: {} }, onRejectMatch });
  await settle();
  expect(verified.querySelector('[data-testid="match-note"]')).toBeNull();
});

it("styles the full album video like a playlist link", async () => {
  const candidate = { id: "youtube:abcdefghijk", provider: "youtube", url: "https://www.youtube.com/watch?v=abcdefghijk", title: "Green LP", formats: [],
    sourceMetadata: { albumSongSource: { kind: "video", id: "abcdefghijk", title: "Green LP", section: [120, 300] } } };
  const target = render({ ...radioTrack, id: "spotify:1", provider: "spotify", provenance: {} }, { candidate });
  await settle();
  expect(target.querySelector('a.playlist-membership-link')?.textContent).toContain("Full album video: Green LP, from 2:00");
});

it("keeps an AI Soulseek download unverified without a playback upload to reject", async () => {
  const target = render({ ...radioTrack, id: "slskd:ai-file", provider: "slskd", provenance: { aiMatched: true } }, { onRejectMatch: vi.fn() });
  await settle();
  expect(target.querySelector('[data-testid="match-note"]')?.textContent).toBe("Matched by AI, not verified");
  expect(target.querySelector('[data-testid="reject-match"]')).toBeNull();
});

it("offers beat detection beside the tempo for a song outside playback", async () => {
  const run = vi.fn();
  const target = render({ ...radioTrack, id: "file", provider: "local", providerId: "file", provenance: {}, bpm: 123 },
    { detect: { run, status: "No steady beat found" } });
  await settle();
  const action = [...target.querySelectorAll("button")].find(b => b.textContent === "Detect again")!;
  action.click();
  expect(run).toHaveBeenCalledOnce();
  expect(action.closest("dl")?.textContent).toContain("123 BPM");
  expect(action.closest("dd")?.textContent).toContain("No steady beat found");
});

it("names a 78 rpm record by label, number and side", async () => {
  const target = render({ id: "archive78:78_a_gbia1a", provider: "archive78", providerId: "78_a_gbia1a",
    title: "Night Drive", artist: "The Harbour Band", album: "Lantern 12-A",
    provenance: { record: { side: "A" } } } as unknown as Track);
  await settle();
  expect(target.textContent).toContain("Lantern 12-A, side A");
});
