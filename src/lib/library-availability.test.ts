import { describe, expect, it } from "vitest";
import { deduplicateTrackFiles, filePresence, trackAvailabilityLabel } from "./library-availability";
import { libraryOriginLabel, matchesLibraryCopySource } from "./library";
import type { LocalAsset, Track } from "./types";

const baseTrack: Track = {
  id: "spotify:track-1",
  provider: "spotify",
  providerId: "track-1",
  sourceUrl: "https://open.spotify.com/track/track-1",
  artist: "Lamomali",
  title: "Bel ami",
  favorite: false,
  provenance: {},
  localAvailability: "available",
};

describe("library availability & origin helpers", () => {
  it("marks missing local-only files and optionally marks matchable downloads", () => {
    expect(trackAvailabilityLabel(baseTrack, false)).toBe("Downloaded");
    const missing: Track = { ...baseTrack, localAvailability: "missing" };
    expect(trackAvailabilityLabel(missing, true)).toBe("File missing · streams");
    expect(trackAvailabilityLabel(missing)).toBeNull();
    expect(trackAvailabilityLabel({ ...missing, sourceUrl: "" })).toBeNull();
    const local = { ...missing, provider: "local", sourceUrl: "file:///missing.flac" };
    expect(trackAvailabilityLabel(local)).toBe("File missing");
    expect(trackAvailabilityLabel(local, true)).toBe("File missing");
    for (const provenance of [{ audioCandidate: { url: baseTrack.sourceUrl } }, { portablePlaybackSource: { sourceId: "test" } }, { sources: [{ url: baseTrack.sourceUrl }] }]) {
      expect(trackAvailabilityLabel({ ...local, provenance })).toBeNull();
    }
    expect(trackAvailabilityLabel({ ...baseTrack, localAvailability: "none" }, false)).toBeNull();
  });

  it("trusts the reported presence of a record that came without its path", () => {
    const record = (id: string, presence?: string) => ({
      id, recordingId: "local:1", hash: "same", finalCodec: "mp3", processing: "existing-local-file", track: baseTrack, presence,
    }) as unknown as LocalAsset;
    expect(filePresence(record("a", "missing"))).toBe("missing");
    expect(filePresence(record("b", "present"))).toBe("present");
    expect(filePresence(record("c"))).toBe("unverified");
    expect(deduplicateTrackFiles([record("a", "missing"), record("b", "present")])).toHaveLength(2);
  });

  it("deduplicates same-hash copies across OS filename suffixes while keeping distinct hashes or folders", () => {
    const first: LocalAsset & { presence: "present" | "missing" | "unverified" } = {
      id: "a1",
      recordingId: baseTrack.id,
      path: "/music/Bel ami.flac",
      hash: "f9bf6e96",
      sourceCodec: "flac",
      finalCodec: "flac",
      processing: "complete",
      track: baseTrack,
      presence: "missing",
    };
    const duplicate = { ...first, id: "a2", path: "/music/Bel ami (2).flac", presence: "present" as const };
    const hyphenated = { ...first, id: "a3", path: "/music/Bel ami-3.flac", presence: "missing" as const };
    const otherFolder = { ...first, id: "a4", path: "/archive/Bel ami.flac", presence: "present" as const };
    const deduped = deduplicateTrackFiles([first, duplicate, hyphenated, otherFolder]);
    expect(deduped.map(item => item.id)).toEqual(["a2", "a4"]);
    expect(filePresence(deduped[0]!)).toBe("present");
  });

  it("matches library copy locations and formats human-only origin labels", () => {
    expect(matchesLibraryCopySource("spotify", "all")).toBe(true);
    expect(matchesLibraryCopySource("jellyfin", "saved")).toBe(false);
    expect(matchesLibraryCopySource("spotify", "saved")).toBe(true);
    expect(matchesLibraryCopySource("subsonic", "saved,subsonic")).toBe(true);
    expect(matchesLibraryCopySource("spotify", "musicbrainz")).toBe(true);
    expect(matchesLibraryCopySource("jellyfin", "musicbrainz")).toBe(true);
    expect(matchesLibraryCopySource("spotify", "none")).toBe(false);
    expect(libraryOriginLabel("import")).toBe("Browser import");
    expect(libraryOriginLabel("lastfm")).toBe("Last.fm");
    expect(libraryOriginLabel("beatport")).toBe("Beatport");
    expect(libraryOriginLabel("traxsource")).toBe("Traxsource");
  });
});
