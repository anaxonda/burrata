import { describe, expect, it } from "vitest";
import { playingSourceNote } from "./playing-source";

const fmt = (extension: string, lossless = false) => [{ extension, lossless }] as never;

describe("playingSourceNote", () => {
  it("names the actual provider and bitrate when it differs from the row", () => {
    expect(playingSourceNote({ provider: "monochrome" }, { provider: "soundcloud", formats: fmt("mp3") }, { bitrateKbps: 96 })).toBe("Playing from SoundCloud · 96 kbps");
  });
  it("shows lossless and falls back to the codec or nothing", () => {
    expect(playingSourceNote({ provider: "spotify" }, { provider: "monochrome", formats: fmt("flac", true) })).toBe("Playing from Monochrome · lossless");
    expect(playingSourceNote({ provider: "spotify" }, { provider: "youtube", formats: fmt("opus") })).toBe("Playing from YouTube · OPUS");
    expect(playingSourceNote({ provider: "spotify" }, { provider: "youtube", formats: [] as never })).toBe("Playing from YouTube");
  });
  it("does not call a stream lossless because the row said so", () => {
    expect(playingSourceNote({ provider: "spotify" }, { provider: "monochrome", formats: fmt("flac", true) }, { codec: "aac", bitrateKbps: 256 })).toBe("Playing from Monochrome · 256 kbps");
  });
  it("is silent when the source matches, is unknown, or the row is local", () => {
    expect(playingSourceNote({ provider: "monochrome" }, { provider: "monochrome", formats: fmt("flac", true) })).toBeNull();
    expect(playingSourceNote({ provider: "monochrome" }, null)).toBeNull();
    expect(playingSourceNote({ provider: "local" }, { provider: "youtube", formats: fmt("opus") })).toBeNull();
  });
});
