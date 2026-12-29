// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Candidate, LocalAsset } from "./lib/types";
import { requestSoulseekHelp } from "./lib/soulseek-help";
import DownloadSourceChooser from "./DownloadSourceChooser.svelte";
import { chip as listChip, durationInput, typeDuration } from "./test-list-controls";
import { bestCandidate, candidateBadges, candidateSizeLabel, filterBySources, groupDownloadCandidates, sourceChips, whyBest } from "./lib/download-source-chooser";

const candidate = (id: string, provider: string, overrides: Partial<Candidate> = {}): Candidate => ({
  id, provider, url: `https://${provider}.example/${id}`, title: `${provider} ${id}`, formats: [], permission: "allowed",
  confidence: "medium", score: 0.7, reasons: [], official: false, ...overrides,
});
let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });

describe("download source grouping", () => {
  it("puts the preferred and configured providers first, then sorts candidates by match inside each group", () => {
    const candidates = [candidate("a", "youtube", { confidence: "high", score: .9 }), candidate("b", "slskd"), candidate("c", "soundcloud")];
    expect(groupDownloadCandidates(candidates, { preferredProvider: "slskd", providerOrder: ["youtube", "soundcloud"], sort: "match" }).map((group) => group.provider)).toEqual(["slskd", "youtube", "soundcloud"]);
  });

  it("uses explicit lossless format metadata and never compares bitrate across different codecs", () => {
    const flac = candidate("flac", "source", { formats: [{ id: "f", codec: "flac", extension: "flac", bitrate: 700, lossless: true }] });
    const opus = candidate("opus", "source", { formats: [{ id: "o", codec: "opus", extension: "webm", bitrate: 160, lossless: false }] });
    expect(groupDownloadCandidates([opus, flac], { sort: "quality" })[0].candidates.map((item) => item.id)).toEqual(["flac", "opus"]);
    expect(groupDownloadCandidates([opus, candidate("aac", "source", { formats: [{ id: "a", codec: "aac", extension: "m4a", bitrate: 256, lossless: false }] })], { sort: "quality" })[0].candidates.map((item) => item.id)).toEqual(["opus", "aac"]);
  });

  it("ranks a Bandcamp stream below stronger downloads in Quality unless explicitly preferred", () => {
    const stream = candidate("stream", "bandcamp", { formats: [{ id: "mp3-128", codec: "mp3", extension: "mp3", bitrate: 128, lossless: false }] });
    const peer = candidate("verified-peer", "slskd", { confidence: "high", formats: [{ id: "flac", codec: "flac", extension: "flac", lossless: true }] });
    const other = candidate("higher-mp3", "soundcloud", { confidence: "high", formats: [{ id: "mp3-320", codec: "mp3", extension: "mp3", bitrate: 320, lossless: false }] });
    const options = { sort: "quality" as const, providerOrder: ["bandcamp", "slskd", "soundcloud"] };
    expect(groupDownloadCandidates([stream, peer, other], options).map(group => group.provider)).toEqual(["slskd", "soundcloud", "bandcamp"]);
    expect(groupDownloadCandidates([stream, peer, other], { ...options, preferredProvider: "bandcamp" }).map(group => group.provider)).toEqual(["bandcamp", "slskd", "soundcloud"]);
  });

  it("sorts known durations in either direction and keeps unknown lengths last", () => {
    const candidates = [
      candidate("short", "source", { durationSeconds: 60 }),
      candidate("unknown", "source"),
      candidate("long", "source", { durationSeconds: 180 }),
    ];
    expect(groupDownloadCandidates(candidates, { sort: "duration" })[0]!.candidates.map(item => item.id)).toEqual(["short", "long", "unknown"]);
    expect(groupDownloadCandidates(candidates, { sort: "duration", direction: "desc" })[0]!.candidates.map(item => item.id)).toEqual(["long", "short", "unknown"]);
  });

  it("uses inspected web format sizes and honors an explicit format selection", () => {
    const known = candidate("known", "youtube", { formats: [
      { id: "aac", codec: "aac", extension: "m4a", lossless: false, sizeBytes: 3_145_728 },
      { id: "opus", codec: "opus", extension: "webm", lossless: false, sizeBytes: 4_194_304 },
      { id: "unknown", codec: "opus", extension: "webm", lossless: false },
    ] });
    expect(candidateSizeLabel(known)).toBe("3.0 MB–4.0 MB");
    expect(candidateSizeLabel(known, "opus")).toBe("4.0 MB");
    expect(candidateSizeLabel(known, "unknown")).toBe("Size unknown");
    expect(groupDownloadCandidates([candidate("unchecked", "youtube"), known], { sort: "size" })[0]!.candidates[0]).toBe(known);
  });
});

describe("DownloadSourceChooser", () => {
  it("keeps selection owned by the parent while the source list is loading", async () => {
    const first = candidate("first", "youtube");
    const onSelect = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadSourceChooser, { target, props: { candidates: [first], selected: first, loading: true, onSelect } });
    destroy = () => unmount(instance);
    await tick();
    const selected = target.querySelector<HTMLButtonElement>("button.candidate[aria-pressed='true']");
    expect(selected?.textContent).toContain("youtube first");
    expect(target.textContent).toContain("Searching for more sources");
    expect(target.querySelectorAll("button.candidate[aria-pressed='true']")).toHaveLength(1);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it("shows peer size, availability, and clearly unverified lossless claims", async () => {
    const peer = candidate("peer", "slskd", {
      source: { kind: "soulseek", username: "music-peer", filename: "Tune.flac", size_bytes: 25_000_000 },
      formats: [{ id: "flac", codec: "FLAC", extension: "flac", lossless: true }],
    });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadSourceChooser, { target, props: { candidates: [peer], onSelect: vi.fn() } });
    destroy = () => unmount(instance);
    await tick();
    expect(target.textContent).toContain("23.8 MB");
    expect(target.textContent).toContain("Soulseek · 1");
    expect(target.textContent).toContain("Peer source · unverified");
    expect(target.textContent?.replace(/\s+/g, " ")).toMatch(/Lossless listed\s*·\s*unverified/);
  });

  it("labels a downloadable Bandcamp stream as MP3 at 128 kbps", async () => {
    const stream = candidate("stream", "bandcamp", { formats: [{ id: "mp3-128", codec: "mp3", extension: "mp3", bitrate: 128, lossless: false }] });
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadSourceChooser, { target, props: { candidates: [stream], onSelect: vi.fn() } });
    destroy = () => unmount(instance);
    await tick();
    expect(target.querySelector("button.candidate")?.textContent).toContain("MP3 · 128 kbps · Bandcamp stream");
    expect(target.querySelector("button.candidate")?.textContent).not.toMatch(/lossless|original/i);
  });

  it("filters source rows by a duration bound", async () => {
    const candidates = [candidate("short", "source", { durationSeconds: 60 }), candidate("long", "source", { durationSeconds: 180 })];
    const target = document.createElement("dialog"); document.body.append(target); target.open = true;
    const instance = mount(DownloadSourceChooser, { target, props: { candidates, onSelect: vi.fn() } });
    destroy = () => unmount(instance);
    await tick();
    const filters = target.querySelector<HTMLButtonElement>('[aria-label="Filter download sources"]')!;
    expect(filters.getAttribute("aria-expanded")).toBe("false");
    filters.click(); await tick();
    const minimum = durationInput(target, "Minimum")!;
    await typeDuration(target, "Minimum", "2:00");
    expect(target.querySelectorAll("button.candidate")).toHaveLength(1);
    expect(target.querySelector("button.candidate")?.textContent).toContain("source long");
    minimum.focus();
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    minimum.dispatchEvent(escape);
    await tick();
    expect(minimum.value).toBe("2:00");
    expect(filters.getAttribute("aria-expanded")).toBe("false");
    expect(escape.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(filters);
  });

  it("shows local file facts and marks the active file instead of offering it again", async () => {
    const asset: LocalAsset = { id: "asset-1", recordingId: "t1", path: "/music/song.flac", hash: "h", sourceCodec: "flac", finalCodec: "FLAC", finalBitrate: 900, processing: "complete", track: { id: "t1", provider: "library", providerId: "t1", sourceUrl: "", artist: "Artist", title: "Song", favorite: false, provenance: {} } };
    const onReplace = vi.fn(), onPreferred = vi.fn();
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadSourceChooser, { target, props: { candidates: [], onSelect: vi.fn(), existingFiles: [asset], preferredAssetId: "asset-1", onReplace, onPreferred } });
    destroy = () => unmount(instance);
    await tick();
    expect(target.textContent).toContain("song.flac");
    expect(target.textContent).toContain("FLAC · 900 kbps");
    expect(target.querySelector<HTMLButtonElement>(".file-actions button[aria-current='true']")?.textContent).toContain("Current");
    expect(target.querySelector<HTMLButtonElement>(".file-actions button:not(.replace)")?.disabled).toBe(true);
    target.querySelector<HTMLButtonElement>(".file-actions .replace")?.click();
    expect(onReplace).toHaveBeenCalledWith("asset-1");
    expect(onPreferred).not.toHaveBeenCalled();
  });
});

describe("unified download sheet", () => {
  const lossless = [{ id: "f", codec: "flac", extension: "flac", lossless: true }];
  const mixed = () => [
    candidate("yt1", "youtube", { confidence: "medium", score: .6 }),
    candidate("yt2", "youtube", { confidence: "low", score: .3 }),
    candidate("sc1", "soundcloud", { confidence: "low", score: .2 }),
    candidate("peer1", "slskd", { confidence: "high", score: .95, formats: lossless, source: { kind: "soulseek", username: "p", filename: "a.flac", size_bytes: 20_000_000 }, reasons: ["availability:free-upload-slot"] }),
  ];
  const mountSheet = async (props: Record<string, unknown>) => {
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadSourceChooser, { target, props: { onSelect: vi.fn(), ...props } });
    destroy = () => unmount(instance);
    await tick();
    return target;
  };

  it("counts sources per provider and filters by one or several chips", async () => {
    const items = mixed();
    expect(sourceChips(items).map(chip => `${chip.label}:${chip.count}`)).toEqual(["Soulseek:1", "SoundCloud:1", "YouTube:2"]);
    expect(filterBySources(items, ["youtube", "slskd"]).map(item => item.id).sort()).toEqual(["peer1", "yt1", "yt2"]);
    expect(filterBySources(items, [])).toHaveLength(4);
    const target = await mountSheet({ candidates: items });
    const chip = (text: string) => listChip(target, text)!;
    expect(chip("YouTube · 2")).toBeTruthy();
    chip("YouTube · 2").click(); await tick();
    chip("Soulseek · 1").click(); await tick();
    expect(chip("YouTube · 2").getAttribute("aria-pressed")).toBe("true");
    expect(target.textContent).toContain("3 sources");
    expect(target.textContent).not.toContain("soundcloud sc1");
    // Clearing both chips means every source again.
    chip("YouTube · 2").click(); await tick();
    chip("Soulseek · 1").click(); await tick();
    expect(target.textContent).toContain("4 sources");
  });

  it("pins the best candidate with a why line and folds every other provider", async () => {
    const items = mixed();
    expect(bestCandidate(items)?.id).toBe("peer1");
    expect(whyBest(items[3]!)).toMatch(/High match · lossless listed · free upload slot/);
    const target = await mountSheet({ candidates: items });
    expect(target.querySelector(".best-pick")?.textContent).toContain("slskd peer1");
    expect(target.querySelector(".best-pick .why")?.textContent).toContain("High match");
    const toggles = [...target.querySelectorAll<HTMLButtonElement>(".section-toggle")];
    const state = Object.fromEntries(toggles.map(toggle => [toggle.textContent?.trim().split(/\d/)[0]?.replace(/[▾▸]/g, "").trim(), toggle.getAttribute("aria-expanded")]));
    expect(state).toMatchObject({ Soulseek: "true", YouTube: "false", SoundCloud: "false" });
    // Folded sections show no rows; the pinned row is not repeated in its own section.
    expect(target.querySelectorAll("button.candidate")).toHaveLength(1);
    toggles.find(toggle => toggle.textContent?.includes("YouTube"))!.click(); await tick();
    expect(target.querySelectorAll("button.candidate")).toHaveLength(3);
  });

  it("opens the section holding the selected source and pre-marks the best as selected by the parent", async () => {
    const items = mixed();
    const target = await mountSheet({ candidates: items, selected: items[1] });
    expect(target.querySelector("button.candidate[aria-pressed='true']")?.textContent).toContain("youtube yt2");
  });

  it("filters on lossless, bitrate and size and replaces stacked text with badges", async () => {
    const items = mixed();
    const target = await mountSheet({ candidates: items });
    listChip(target, "Lossless only")!.click(); await tick();
    expect(target.textContent).toContain("1 source");
    expect(target.querySelector(".badges")?.textContent).toMatch(/High match/);
    expect(target.querySelector(".badges")?.textContent).toMatch(/Free slot/);
    expect(target.textContent).not.toMatch(/Source available|Availability unknown/);
    expect(candidateBadges(candidate("x", "youtube")).map(badge => badge.label)).toEqual(["Medium match"]);
    expect(candidateBadges(candidate("x", "youtube", { permission: "restricted" })).map(badge => badge.label)).toContain("Restricted");
  });
});


describe("Soulseek help in the open download chooser", () => {
  const source = { kind: "soulseek" as const, username: "peer", filename: "Music/Album/Track.flac", size_bytes: 42 };
  const normal = candidate("first", "slskd", { source });
  const suggested = candidate("second", "slskd", { source, score: 0.1 });

  it("pins a suggestion without selecting or starting it, even when it came from an empty search", async () => {
    const onSelect = vi.fn();
    const target = document.createElement("div");
    document.body.append(target);
    await requestSoulseekHelp(async () => [normal, { ...suggested, aiSuggestion: true }], () => true,
      (candidates, soulseekSuggestion) => {
        expect(candidates).toEqual([normal, suggested]);
        const instance = mount(DownloadSourceChooser, { target, props: { candidates, soulseekSuggestion, selected: normal, onSelect } });
        destroy = () => unmount(instance);
      });
    await tick();
    expect(target.querySelector(".best-label")?.textContent).toBe("AI suggestion");
    const first = target.querySelector<HTMLButtonElement>(".candidate")!;
    expect(first.textContent).toContain("second");
    expect(first.getAttribute("aria-pressed")).toBe("false");
    expect(target.querySelector('[aria-pressed="true"].candidate')?.textContent).toContain("first");
    expect(onSelect).not.toHaveBeenCalled();
    first.click();
    expect(onSelect).toHaveBeenCalledWith(suggested);
  });

  it("drops late rows and labels after closing or changing songs and ignores failures", async () => {
    const show = vi.fn();
    let generation = 1;
    const pending = requestSoulseekHelp(async () => [{ ...suggested, aiSuggestion: true }], () => generation === 1, show);
    generation++;
    await pending;
    await requestSoulseekHelp(async () => { throw new Error("offline"); }, () => true, show);
    expect(show).not.toHaveBeenCalled();
  });
});
