import { describe, expect, it } from "vitest";
import { defaultBookmarkName, groupBookmarksByTrack, visibleBookmarkMarkers, type TrackBookmark } from "./track-bookmarks";
import { artistCreditNames, shortArtistCredit } from "./track-display";
import { matchingAlbumCover, sourceArtwork, catalogCoverUrls } from "./playing-cover";
import type { Track } from "./types";
import type { ArtistReleaseRef } from "./artist-types";

const track = (id: string, extra: Partial<Track> = {}) => ({ id, title: id, artist: "A", provider: "youtube", providerId: id, ...extra }) as Track;
const bookmark = (id: string, sourceKey: string, positionSeconds: number): TrackBookmark => ({
  id, sourceKey, recordingId: null, track: track(sourceKey), positionSeconds, name: id, note: "", createdAt: "", updatedAt: "",
});

describe("track bookmarks", () => {
  it("names, filters and groups bookmarks", () => {
    expect(defaultBookmarkName(65)).toBe("Bookmark 1:05");
    expect(visibleBookmarkMarkers([bookmark("late", "k", 500), bookmark("b", "k", 20), bookmark("a", "k", 10)], 100).map(item => item.id)).toEqual(["a", "b"]);
    expect(visibleBookmarkMarkers([bookmark("a", "k", 10)], 0)).toEqual([]);
    const groups = groupBookmarksByTrack([bookmark("x2", "x", 20), bookmark("y", "y", 1), bookmark("x1", "x", 5)]);
    expect(groups.map(group => [group.key, group.bookmarks.map(item => item.id)])).toEqual([["x", ["x1", "x2"]], ["y", ["y"]]]);
  });
});

describe("long artist credits", () => {
  it("shows two names plus a count only beyond three names", () => {
    expect(artistCreditNames("A, B & C")).toEqual(["A", "B", "C"]);
    expect(shortArtistCredit("A, B & C")).toMatchObject({ text: "A, B & C", truncated: false });
    expect(shortArtistCredit("A, B, C & D")).toEqual({ text: "A, B +2 more", full: "A, B, C & D", truncated: true, hidden: 2 });
    expect(shortArtistCredit(undefined).text).toBe("");
  });
});

describe("playing cover lookup", () => {
  it("prefers proper source covers over video thumbnails", () => {
    expect(sourceArtwork(track("t"), { provider: "bandcamp", artworkUrl: "https://f4.bcbits.com/img/a.jpg" }).cover).toBe("https://f4.bcbits.com/img/a.jpg");
    expect(sourceArtwork(track("t"), { provider: "youtube", artworkUrl: "https://i.ytimg.com/vi/x/hq.jpg" })).toEqual({ cover: null, thumbnail: "https://i.ytimg.com/vi/x/hq.jpg" });
    expect(sourceArtwork(track("t"), { provider: "spotify", artworkUrl: "http://insecure.test/a.jpg" }).cover).toBeNull();
  });
  it("uses Cover Art Archive identifiers from provenance", () => {
    const id = "0f6d4c1e-0000-4000-8000-000000000001";
    expect(catalogCoverUrls(track("t", { provider: "musicbrainz", provenance: { releaseGroupId: id } }))).toEqual([`https://coverartarchive.org/release-group/${id}/front-250`]);
  });
  it("accepts only album search results matching album and artist", () => {
    const item = (title: string, artist: string, url: string) => ({ title, credits: [{ name: artist, role: "Artist", sourceUrl: "" }], artworkUrls: [url], sourceUrl: "", tracks: [], release: { provider: "spotify", id: "x" } }) as unknown as ArtistReleaseRef;
    const items = [item("Other", "A", "https://img.test/other.jpg"), item("Album (Deluxe)", "B", "https://img.test/b.jpg"), item("Album", "A", "https://img.test/a.jpg")];
    expect(matchingAlbumCover(items, "A & Friend", "Album")).toBe("https://img.test/a.jpg");
    expect(matchingAlbumCover(items, "Nobody", "Album")).toBeNull();
  });
});

import { clusterBookmarkMarkers } from "./track-bookmarks";
describe("clusterBookmarkMarkers", () => {
  const mark = (id: string, positionSeconds: number) => ({ id, name: id, note: "", positionSeconds }) as never;
  it("merges marks closer than a finger and keeps far ones alone", () => {
    const groups = clusterBookmarkMarkers([mark("a", 10), mark("b", 12), mark("c", 100)], 200, 400, 30);
    expect(groups.map(group => group.bookmarks.length)).toEqual([2, 1]);
  });
  it("never merges without a measured width or on a pointer device", () => {
    expect(clusterBookmarkMarkers([mark("a", 10), mark("b", 10.5)], 200, 0, 30)).toHaveLength(2);
    expect(clusterBookmarkMarkers([mark("a", 10), mark("b", 10.5)], 200, 400, 0)).toHaveLength(2);
  });
});
