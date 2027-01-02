import { describe, expect, it } from "vitest";
import isrcNormalization from "../../docs/fixtures/isrc-normalization.json";
import { groupCatalogItems, releaseCatalogIdentity, searchCatalogIdentity, verifiedSearchPlaybackLinks } from "./catalog-identity";

describe("catalog identities", () => {
  it("joins a locally verified recording to matching YouTube Music metadata, but fences conflicting editions", () => {
    const song = { title: "Song", artist: "Artist", durationSeconds: 180 };
    const catalog = { id: "a", kind: "track", sourceId: "musicbrainz", track: song };
    const video = { id: "b", kind: "track", sourceId: "youtube-music", url: "https://music.youtube.com/watch?v=0123456789a", track: song };
    const mappings = { "musicbrainz:track:a": "0123456789a" };
    const rows = [catalog, video];
    const links = verifiedSearchPlaybackLinks(rows, mappings);
    expect(links["musicbrainz:track:a"]).toBe("https://www.youtube.com/watch?v=0123456789a");
    expect(groupCatalogItems(rows, row => {
      const identity = searchCatalogIdentity(row);
      const link = links[`${row.sourceId}:${row.kind}:${row.id}`];
      if (link) identity.links = [...(identity.links ?? []), link];
      return identity;
    })).toHaveLength(1);
    expect(verifiedSearchPlaybackLinks([catalog, { ...video, track: { ...song, version: "live" } }], mappings)).toEqual({});
    expect(verifiedSearchPlaybackLinks([catalog, { ...video, track: { ...song, durationSeconds: 200 } }], mappings)).toEqual({});
    expect(verifiedSearchPlaybackLinks([catalog, video, { ...video, id: "conflict", track: { ...song, artist: "Other" } }], mappings)).toEqual({});
    expect(verifiedSearchPlaybackLinks(rows, { "musicbrainz:track:a": "bad" })).toEqual({});
    expect(verifiedSearchPlaybackLinks(rows, {})).toEqual({});
  });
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

  it("keeps different same-provider artists apart when an external profile is shared", () => {
    const profile = "https://artist.bandcamp.com";
    const rows = [
      { id: "one", sourceId: "musicbrainz", kind: "artist", identityLinks: [profile] },
      { id: "two", sourceId: "musicbrainz", kind: "artist", identityLinks: [profile] },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity)).toHaveLength(2);
  });

  it.each(isrcNormalization)("groups Search recordings only for validated ISRC evidence ($input)", ({ input, expected }) => {
    const recording = { title: "Song", artist: "Artist", durationSeconds: 180 };
    const rows = [
      { id: "a", kind: "track", sourceId: "musicbrainz", track: { ...recording, isrc: "USBB40581215" } },
      { id: "b", kind: "track", sourceId: "deezer", track: { ...recording, isrc: input } },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity)).toHaveLength(expected ? 1 : 2);
  });

  it.each([
    ["US-ABC-12-34567", true],
    ["usabc1234567", true],
    [" USABC1234567 ", true],
    ["USA-BC1234567", false],
    ["USABC12345678", false],
  ])("applies recording ISRC validation to %s", (isrc, shouldGroup) => {
    const recording = { title: "Song", artist: "Artist", durationSeconds: 180 };
    const rows = [
      { id: "a", kind: "track", sourceId: "musicbrainz", track: { ...recording, isrc: "USABC1234567" } },
      { id: "b", kind: "track", sourceId: "deezer", track: { ...recording, isrc } },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity)).toHaveLength(shouldGroup ? 1 : 2);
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

  it("groups same-provider album editions only when both carry their tracklist proof", () => {
    const rows = ["093VZZbxYt6AqQdA1ZKifR", "0123456789012345678901"].map(id => ({
      release: { provider: "spotify", id },
      sourceUrl: `https://open.spotify.com/album/${id}`,
    }));
    expect(groupCatalogItems(rows, releaseCatalogIdentity)).toHaveLength(2);
    expect(groupCatalogItems(rows.map(row => ({ ...row, editionProofKeys: ["pair"] })), releaseCatalogIdentity)[0]?.items)
      .toHaveLength(2);
  });

  it("keeps a shared external album target separate from all MusicBrainz groups claiming it", () => {
    const first = "11223344-1234-4444-8888-123412341234";
    const second = "11223344-1234-4444-8888-123412341235";
    const target = "https://www.discogs.com/master/123";
    const a = { release: { provider: "musicbrainz", id: first }, sourceUrl: `https://musicbrainz.org/release-group/${first}`, identityLinks: [target], editionProofKeys: ["contested"] };
    const b = { release: { provider: "musicbrainz", id: second }, sourceUrl: `https://musicbrainz.org/release-group/${second}`, identityLinks: ["https://discogs.com/master/123-Title"] };
    const external = { release: { provider: "discogs", id: "123" }, sourceUrl: target, identityLinks: [a.sourceUrl], editionProofKeys: ["contested"] };
    // Repeated observations of the exact same provider entity still deduplicate.
    const repeated = { ...external, sourceUrl: `${target}?utm_source=fixture`, identityLinks: [] };
    for (const rows of [[a, b, external, repeated], [external, b, repeated, a]]) {
      const groups = groupCatalogItems(rows, releaseCatalogIdentity).map(group => group.items);
      expect(groups).toEqual(expect.arrayContaining([[a], [b], [external, repeated]]));
      expect(groups).toHaveLength(3);
    }
  });

  it("still links a target claimed by multiple editions of one verified MusicBrainz group", () => {
    const group = "11223344-1234-4444-8888-123412341234";
    const edition = "11223344-1234-4444-8888-123412341235";
    const target = "https://www.discogs.com/master/234";
    const rows = [
      { release: { provider: "musicbrainz", id: group }, sourceUrl: `https://musicbrainz.org/release-group/${group}`, identityLinks: [target] },
      { release: { provider: "musicbrainz", id: edition }, sourceUrl: `https://musicbrainz.org/release/${edition}`, releaseGroupId: group, identityLinks: [target] },
      { release: { provider: "discogs", id: "234" }, sourceUrl: target },
    ];
    expect(groupCatalogItems(rows, releaseCatalogIdentity).map(group => group.items)).toEqual([rows]);
  });

  it("preserves explicit album associations and leaves a contested tracklist bridge separate", () => {
    const first = "11223344-1234-4444-8888-123412341234";
    const second = "11223344-1234-4444-8888-123412341235";
    const linkedFirst = { release: { provider: "discogs", id: "123" }, sourceUrl: "https://www.discogs.com/master/123", editionProofKeys: ["first-bridge", "safe"] };
    const linkedSecond = { release: { provider: "discogs", id: "234" }, sourceUrl: "https://www.discogs.com/master/234", editionProofKeys: ["second-bridge"] };
    const a = { release: { provider: "musicbrainz", id: first }, sourceUrl: `https://musicbrainz.org/release-group/${first}`, identityLinks: [linkedFirst.sourceUrl] };
    const b = { release: { provider: "musicbrainz", id: second }, sourceUrl: `https://musicbrainz.org/release-group/${second}`, identityLinks: [linkedSecond.sourceUrl] };
    const bridge = { release: { provider: "spotify", id: "bridge" }, sourceUrl: "https://open.spotify.com/album/bridge", editionProofKeys: ["first-bridge", "second-bridge"] };
    const safe = { release: { provider: "monochrome", id: "safe" }, sourceUrl: "https://tracks.monochrome.st/releases/safe", editionProofKeys: ["safe"] };
    for (const rows of [[a, linkedFirst, bridge, linkedSecond, b, safe], [bridge, linkedSecond, linkedFirst, safe, b, a]]) {
      const groups = groupCatalogItems(rows, releaseCatalogIdentity).map(group => group.items.map(item => item.sourceUrl).sort());
      expect(groups).toEqual(expect.arrayContaining([
        [a, linkedFirst, safe].map(item => item.sourceUrl).sort(),
        [b, linkedSecond].map(item => item.sourceUrl).sort(),
        [bridge.sourceUrl],
      ]));
      expect(groups).toHaveLength(3);
    }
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
  it("does not equate Monochrome and Tidal IDs without a verified link", () => {
    const tidal = "https://tidal.com/artist/123";
    const mono = "https://tracks.monochrome.st/artists/123";
    const rows = [
      { id: "a", sourceId: "monochrome", kind: "artist", url: mono },
      { id: "b", sourceId: "tidal", kind: "artist", url: tidal },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity)).toHaveLength(2);
    expect(groupCatalogItems([{ ...rows[0], identityLinks: [tidal] }, rows[1]], searchCatalogIdentity)).toHaveLength(1);
  });

  it("allows verified multiple IDs from one provider without merging namesakes", () => {
    const first = "https://open.spotify.com/artist/1111111111111111111111";
    const second = "https://open.spotify.com/artist/2222222222222222222222";
    const rows = [
      { id: "one", sourceId: "spotify", kind: "artist", url: first },
      { id: "two", sourceId: "spotify", kind: "artist", url: second },
      { id: "three", sourceId: "spotify", kind: "artist", url: "https://open.spotify.com/artist/3333333333333333333333" },
      { id: "mb", sourceId: "musicbrainz", kind: "artist", identityLinks: [first, second] },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity).map(group => group.items.map(row => row.id)))
      .toEqual([["one", "two", "mb"], ["three"]]);
  });

  it("uses storefront and profile URLs only for their typed entity", () => {
    const rows = [
      { id: "mb", sourceId: "musicbrainz", kind: "artist", identityLinks: ["https://example.bandcamp.com/", "https://soundcloud.com/example"] },
      { id: "bc", sourceId: "bandcamp", kind: "artist", url: "https://example.bandcamp.com/music" },
      { id: "sc", sourceId: "soundcloud", kind: "artist", url: "https://soundcloud.com/example" },
      { id: "track", sourceId: "soundcloud", kind: "track", url: "https://soundcloud.com/example/song" },
      { id: "other", sourceId: "soundcloud", kind: "artist", url: "https://soundcloud.com/example/song" },
    ];
    expect(groupCatalogItems(rows, searchCatalogIdentity).map(group => group.items.map(row => row.id)))
      .toEqual([["mb", "bc", "sc"], ["track"], ["other"]]);
  });

});

it("keeps a 78 rpm transfer apart from a modern recording of the same song", () => {
  const row = (sourceId: string, id: string, url: string, duration?: number) => ({ sourceId, id, kind: "track", url,
    track: { title: "Night Drive", artist: "The Harbour Band", durationSeconds: duration, sourceUrl: url } });
  const groups = groupCatalogItems([
    row("deezer", "1", "https://www.deezer.com/track/1", 180),
    row("archive78", "archive78:78_night-drive_gbia0000001a", "https://archive.org/details/78_night-drive_gbia0000001a"),
    row("archive78", "archive78:78_night-drive_gbia0000002a", "https://archive.org/details/78_night-drive_gbia0000002a"),
  ], searchCatalogIdentity);
  expect(groups).toHaveLength(3);
});
