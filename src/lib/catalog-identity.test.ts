import { describe, expect, it } from "vitest";
import { groupCatalogItems, releaseCatalogIdentity, searchCatalogIdentity } from "./catalog-identity";

describe("catalog identities", () => {
  it("groups verified artist links and preserves earlier positions", () => {
    const spotify = "https://open.spotify.com/artist/093VZZbxYt6AqQdA1ZKifR";
    const youtube = "https://music.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa";
    const rows = [
      { id: "sp", sourceId: "spotify", kind: "artist", url: spotify },
      { id: "yt", sourceId: "youtube-music", kind: "artist", url: youtube },
      { id: "mb", sourceId: "musicbrainz", kind: "artist", identityLinks: [spotify, youtube] },
      { id: "other", sourceId: "youtube", kind: "channel", url: youtube },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity).map(group => group.items.map(row => row.id)))
      .toEqual([["sp", "yt", "mb"], ["other"]]);
  });

  it("requires corroborated recording evidence and fences conflicting direct links", () => {
    const sourceUrl = "https://music.youtube.com/watch?v=0123456789a";
    const base = { title: "Song", artist: "Artist", isrc: "USABC1234567", durationSeconds: 180 };
    const rows = [
      { id: "mb", sourceId: "musicbrainz", kind: "track", track: base },
      { id: "deezer", sourceId: "deezer", kind: "track", track: { ...base, durationSeconds: 181 } },
      { id: "slow", sourceId: "monochrome", kind: "track", track: { ...base, durationSeconds: 183 } },
      { id: "yt", sourceId: "youtube-music", kind: "track", url: sourceUrl, track: { ...base, isrc: undefined } },
      { id: "live", sourceId: "spotify", kind: "track", identityLinks: [sourceUrl], track: { ...base, durationSeconds: 220, version: "live" } },
      { id: "no-isrc", sourceId: "itunes", kind: "track", track: { ...base, isrc: undefined } },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity).map(group => group.items.map(row => row.id)))
      .toEqual([["mb", "deezer"], ["slow"], ["yt"], ["live"], ["no-isrc"]]);
  });

  it("keeps editions in a verified release group and respects provider ID namespaces", () => {
    const group = "11223344-1234-4444-8888-123412341234";
    const edition = "11223344-1234-4444-8888-123412341235";
    const rows = [
      { release: { provider: "musicbrainz", id: group }, sourceUrl: `https://musicbrainz.org/release-group/${group}` },
      { release: { provider: "musicbrainz", id: edition }, sourceUrl: `https://musicbrainz.org/release/${edition}`, releaseGroupId: group },
      { release: { provider: "discogs", id: "123" }, sourceUrl: "https://www.discogs.com/master/123" },
      { release: { provider: "discogs", id: "123" }, sourceUrl: "https://www.discogs.com/release/123" },
    ];
    expect(groupCatalogItems(rows, releaseCatalogIdentity).map(item => item.items)).toEqual([rows.slice(0, 2), [rows[2]], [rows[3]]]);
  });

  it("merges exact playlist copies while keeping separate same-title objects", () => {
    const rows = [
      { id: "one", sourceId: "youtube", kind: "playlist", url: "https://www.youtube.com/playlist?list=PLsame" },
      { id: "two", sourceId: "youtube-music", kind: "playlist", url: "https://music.youtube.com/playlist?list=PLsame" },
      { id: "three", sourceId: "youtube", kind: "playlist", url: "https://www.youtube.com/playlist?list=PLdifferent" },
      { id: "four", sourceId: "youtube", kind: "set", url: "https://www.youtube.com/playlist?list=PLsame" },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity).map(group => group.items.map(row => row.id)))
      .toEqual([["one", "two"], ["three"], ["four"]]);
  });
});
