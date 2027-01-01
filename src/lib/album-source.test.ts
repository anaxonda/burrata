import { describe, expect, it } from "vitest";
import { albumSource, albumSourceOrigin, albumSourceText, asksForSource, refusedAlbumSourceId } from "./album-source";

const from = (source: unknown) => albumSource({ sourceMetadata: { albumSongSource: source } } as never);
const playlist = { kind: "playlist", id: "PLabcdefghijkl", title: "Green LP" };
const video = { kind: "video", id: "abcdefghijk", title: "Green (full album)", owner: "x", section: [754.4, 1000] };

describe("album source", () => {
  it("undoes only the album refusal the host actually recorded", () => {
    expect(refusedAlbumSourceId({ albumSourceId: playlist.id }, from(video))).toBe(playlist.id);
    expect(refusedAlbumSourceId({ albumSourceId: null }, from(video))).toBeNull();
    expect(refusedAlbumSourceId({ albumSourceId: "https://invalid.example" }, from(video))).toBeNull();
    expect(refusedAlbumSourceId({ rejected: true }, from(playlist))).toBe(playlist.id);
    expect(refusedAlbumSourceId({ rejected: true }, null)).toBeNull();
  });
  it("names the playlist and opens it in Burrata", () => {
    expect(albumSourceText(from(playlist)!)).toBe("YouTube playlist: Green LP");
    expect(albumSourceOrigin(from(playlist))).toEqual({ name: "Green LP", service: "YouTube", target: { kind: "remote", provider: "youtube", url: "https://www.youtube.com/playlist?list=PLabcdefghijkl" } });
  });
  it("names the full-album video with the start of the song", () => {
    expect(albumSourceText(from(video)!)).toBe("Full album video: Green (full album), from 12:34");
    expect(albumSourceText(from({ ...video, section: [3754, 4000] })!)).toContain("from 1:02:34");
    const origin = albumSourceOrigin(from(video))!;
    expect(origin.name).toBe("Green (full album), 12:34");
    expect(origin.target).toMatchObject({ kind: "video", track: { provider: "youtube", providerId: "abcdefghijk" } });
  });
  it("asks once per album and only when something unsure was found", () => {
    const asked = new Set<string>();
    const failure = (albumSources: boolean) => ({ albumSources }) as never;
    expect(asksForSource(failure(false), "green", asked)).toBe(false);
    expect(asksForSource(failure(true), "green", asked)).toBe(true);
    expect(asksForSource(failure(true), "green", asked)).toBe(false);
    expect(asksForSource(failure(true), "blue", asked)).toBe(true);
  });
  it("is absent for an ordinary source", () => {
    expect(from(undefined)).toBeNull();
    expect(albumSourceOrigin(null)).toBeNull();
  });
});
