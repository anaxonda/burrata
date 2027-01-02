import { expect, it } from "vitest";
import type { Track } from "./types";
import { albumLookupArtist, directCatalogAlbumTarget, freshSpotifyAlbumContext, trackAlbumTarget, youtubeMusicArtist } from "./album-navigation";
const track: Track = {id:"youtube:u_TSn1iO-hg",provider:"youtube",providerId:"u_TSn1iO-hg",sourceUrl:"https://music.youtube.com/watch?v=u_TSn1iO-hg",title:"Song",artist:"Main Act, Guest",album:"Album",favorite:false,provenance:{artistCredits:[{name:"Main Act"},{name:"Guest"}]}};

it("restores only a validated album locator from the exact unchanged Spotify recording",()=>{
  const id="71fwMMqK8Kea3FguUUrl2t",albumId="7j1iNxlcdkJj864Bu0ETPj";
  const old={...track,id:`spotify:${id}`,provider:"spotify",providerId:id,sourceUrl:`https://open.spotify.com/track/${id}`,durationSeconds:235.542,provenance:{}};
  const fresh={...old,provenance:{catalog:{provider:"spotify",providerId:id,verified:true},recordingContext:{albumId,albumUri:`spotify:album:${albumId}`,trackNumber:3}}};
  expect(freshSpotifyAlbumContext(old,fresh)).toEqual({albumId,albumUri:`spotify:album:${albumId}`});
  for (const changed of [{...fresh,title:"Another song"},{...fresh,artist:"Another artist"},{...fresh,album:"Another album"},{...fresh,durationSeconds:240},{...fresh,providerId:"aaaaaaaaaaaaaaaaaaaaaa"},{...fresh,provenance:{...fresh.provenance,recordingContext:{albumId,albumUri:"spotify:album:aaaaaaaaaaaaaaaaaaaaaa"}}}]) expect(freshSpotifyAlbumContext(old,changed)).toBeNull();
  expect(freshSpotifyAlbumContext({...old,provenance:{manualFields:{title:true}}},fresh)).toBeNull();
});

it("searches the album's primary structured artist instead of the track collaboration", () => {
  expect(albumLookupArtist(track)).toBe("Main Act");
  expect(albumLookupArtist({...track, albumArtist:"Album Artist"})).toBe("Album Artist");
  expect(albumLookupArtist({...track, albumArtist:"Unknown"})).toBe("Main Act");
  expect(albumLookupArtist({...track, provenance:{artistCredits:[{name:"Writer",role:"composer"},{name:"Main Act",role:"artist"}]}})).toBe("Main Act");
});
it("preserves atomic names and falls back intact when credit structure is unavailable", () => {
  expect(albumLookupArtist({...track,provenance:{artistCredits:[{name:"Earth, Wind & Fire"}]}})).toBe("Earth, Wind & Fire");
  for(const provenance of [{}, {artistCredits:[{name:"Main Act"},null]}]) expect(albumLookupArtist({...track,provenance})).toBe("Main Act, Guest");
});
it("uses the primary Spotify artist boundary for legacy album hints without splitting names", () => {
  const artists = [{provider:"spotify",id:"aaaaaaaaaaaaaaaaaaaaaa",name:"Earth, Wind & Fire"},{provider:"spotify",id:"bbbbbbbbbbbbbbbbbbbbbb",name:"Guest"}];
  const spotify = {...track,provider:"spotify",artist:"Earth, Wind & Fire, Guest",provenance:{catalog:{provider:"spotify",verified:true,artists}}};
  expect(albumLookupArtist(spotify)).toBe("Earth, Wind & Fire");
  expect(albumLookupArtist({...spotify,provenance:{catalog:{provider:"spotify",verified:true,artists:[...artists,null]}}})).toBe(spotify.artist);
});
it.each([['discogs','123','456'],['musicbrainz','6c56fb1d-e220-40ee-b836-10b6bf992ab7','d50b0808-1c23-43b2-b485-7248849268b2']])("opens the exact %s source release", (provider,releaseId,artistId) => {
  const catalog={...track,provider:"catalog",provenance:{catalogProvider:provider,releaseId,artistCredits:[{name:"Main Act",artist:{provider,id:artistId}}]}};
  expect(directCatalogAlbumTarget(catalog)?.release.release).toEqual({provider,id:releaseId});
  expect(directCatalogAlbumTarget({...catalog,provenance:{...catalog.provenance,releaseId:"../invalid"}})).toBeNull();
  expect(directCatalogAlbumTarget({...catalog,provenance:{...catalog.provenance,artistCredits:[{name:"Main Act",artist:{provider:"wrong",id:artistId}}]}})).toBeNull();
});

it("opens the edition already assigned to a verified MusicBrainz recording result", () => {
  const recordingId = "b09bf481-3621-4c02-93d0-bf56a3eb3286";
  const releaseId = "c1fb68f6-0183-49b0-beff-4f1c8b6b0b4a";
  const artistId = "9be2a5ac-8201-489b-b5f6-91f958bf9060";
  const provider = "musicbrainz";
  const provenance = { releaseId, catalog: { provider, recordingId, verified: true, artists: [{ provider, id: artistId, name: "Ali Farka Touré" }] } };
  const imported: Track = { ...track, provider, providerId: recordingId, id: `${provider}:${recordingId}`,
    sourceUrl: `https://musicbrainz.org/recording/${recordingId}`, album: "Talking Timbuktu",
    provenance };
  expect(directCatalogAlbumTarget(imported)?.release.release).toEqual({ provider, id: releaseId });
  expect(directCatalogAlbumTarget({ ...imported, provenance: { ...provenance, manualFields: { album: true } } })).toBeNull();
});


it("opens an exact YouTube Music album and credited artist for a typed track", () => {
  const artist = { provider: "youtube-music", id: "UCkbbMCA40i18i7UdjayMPAg" };
  const id = "MPREb_example";
  const selected: Track = {
    ...track,
    sourceUrl: `https://www.youtube.com/watch?v=${track.providerId}`,
    provenance: { catalogProvider: "youtube-music", releaseId: id, artistCredits: [{ artist, name: "Main Act" }] },
  };
  expect(directCatalogAlbumTarget(selected)?.release.release).toEqual({ provider: "youtube-music", id });
  expect(youtubeMusicArtist(selected)).toEqual(artist);
  expect(directCatalogAlbumTarget({ ...selected, sourceUrl: track.sourceUrl })).toBeNull();
  expect(youtubeMusicArtist({ ...selected, id: "youtube:wrong-video" })).toBeNull();
});

it("a YouTube Music search row opens the album it names instead of looking one up", () => {
  const channel = (n: string) => `UC${n.repeat(22)}`, credit = (name: string, n: string) => ({ name, provenance: "youtubeMusicStructuredCredits", providerId: channel(n) });
  const row = {
    id: "youtube:4D7u5KF7SP8", provider: "youtube", providerId: "4D7u5KF7SP8", title: "Get Lucky (feat. Pharrell Williams and Nile Rodgers)",
    artist: "Daft Punk, Pharrell Williams", album: "Random Access Memories", durationSeconds: 370,
    provenance: { albumBrowseId: "MPREb_K8qWMWVqXGi", artistCredits: [credit("Daft Punk", "a"), credit("Pharrell Williams", "b")] },
  } as unknown as Track;
  const target = directCatalogAlbumTarget(row);
  expect(target?.artist).toEqual({ provider: "youtube-music", id: channel("a") });
  expect(target?.release).toMatchObject({ title: "Random Access Memories", release: { provider: "youtube-music", id: "MPREb_K8qWMWVqXGi" } });
  const withProvenance = (extra: object) => ({ ...row, provenance: { ...(row.provenance as object), ...extra } }) as Track;
  expect(directCatalogAlbumTarget({ ...row, assetId: "downloaded" })).toBeNull();
  expect(directCatalogAlbumTarget(withProvenance({ albumBrowseId: "../x" }))).toBeNull();
  expect(directCatalogAlbumTarget(withProvenance({ manualFields: { album: true } }))).toBeNull();
  expect(directCatalogAlbumTarget(withProvenance({ artistCredits: [{ name: "Uploader", providerId: channel("a") }] }))).toBeNull();
});

it("opens a 78 rpm side as its own record", () => {
  const target = trackAlbumTarget({ id: "archive78:78_a_gbia1a", provider: "archive78", providerId: "78_a_gbia1a",
    title: "Night Drive", artist: "The Harbour Band", album: "Lantern 12-A", releaseDate: "1931" } as never);
  expect(target).toMatchObject({ kind: "catalog", release: { release: { provider: "archive78", id: "78_a_gbia1a" }, title: "Lantern 12-A", year: 1931 } });
});
