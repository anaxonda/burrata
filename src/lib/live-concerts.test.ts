import { describe, expect, it } from "vitest";
import {
  liveArtistDraft, liveConcertSnapshotRows, relistenLink, rememberViewedShow, stripLiveConcertResults, verifiedLiveArtist, viewedShowsForArtist,
  withoutConcertYoutube, type LiveArtist, type LiveConcertsState,
} from "./live-concerts";

const mbid = "93b7c1d3-842f-4eb4-ae02-2481984c8804";
const artist = { id: "artist_example", name: "Example Artist", slug: "example-artist", url: "https://relisten.net/example-artist", musicbrainzId: mbid } satisfies LiveArtist;

it("requires a unique exact MusicBrainz ID to select a concert artist automatically", () => {
  const namesake = { ...artist, id: "artist_namesake", musicbrainzId: null };
  expect(verifiedLiveArtist([namesake, artist], mbid.toUpperCase())).toBe(artist);
  expect(verifiedLiveArtist([artist], artist.name)).toBeNull();
  expect(verifiedLiveArtist([namesake], mbid)).toBeNull();
  expect(verifiedLiveArtist([artist, { ...artist, id: "artist_duplicate" }], mbid)).toBeNull();
});

it("counts video links and timestamps and drops them across the navigation stack when access changes", () => {
  const position: LiveConcertsState["current"] = {
    scroll: 27,
    page: { kind: "show", artist, sourceId: null, details: null,
      show: { id: "show-1", date: "1978-10-03", venue: null, sourceCount: null, url: "" },
      youtube: { song: "Song", checked: [], complete: true, results: [
        { id: "fixture", url: "", title: "Show", certain: true, marks: [{ kind: "chapter", seconds: 81 }] },
      ] } },
  };
  const state: LiveConcertsState = { current: position, history: [position], future: [position], viewed: [] };
  expect(liveConcertSnapshotRows(state)).toBe(6);
  const cleaned = withoutConcertYoutube(state);
  expect(liveConcertSnapshotRows(cleaned)).toBe(0);
  for (const page of [cleaned.current, ...cleaned.history, ...cleaned.future]) {
    expect(page).toMatchObject({ scroll: 27, page: { artist, kind: "show", youtube: undefined } });
  }
  expect(withoutConcertYoutube(cleaned)).toBe(cleaned);
});

it("retains exact recording selection after cache eviction and carries only the artist text between types", () => {
  const show = { id: "show-1", date: "1978-10-03", venue: null, sourceCount: 1, url: "" };
  const sourceId = "source_" + "a".repeat(26);
  const page = { kind: "show" as const, artist, show, song: "Song", sourceId,
    details: { show, sources: [{ id: sourceId, name: "Tape", url: "", tracks: [] }], truncated: false } };
  const state: LiveConcertsState = { current: { page, scroll: 28 }, history: [], future: [], viewed: [] };
  expect(liveArtistDraft(state, { query: "Initial Query" })).toBe(artist.name);
  const retained = stripLiveConcertResults(state);
  expect(retained.current.page).toMatchObject({ kind: "show", artist, show, song: "Song", sourceId, details: null });
  expect(liveConcertSnapshotRows(retained)).toBe(0);
  expect(liveArtistDraft({ ...state, current: { page: { kind: "artists", query: "Edited Artist", results: null }, scroll: 0 } },
    { query: "Initial Query" })).toBe("Edited Artist");
});

it("sends at most four viewed show references and only for the selected artist", () => {
  let viewed = rememberViewedShow([], "other", { id: "one", date: "1977-05-08" });
  for (let i = 0; i < 5; i++) viewed = rememberViewedShow(viewed, artist.id, { id: `show-${i}`, date: "1978-10-03" });
  viewed = rememberViewedShow(viewed, "other", { id: "one", date: "1977-05-08" });
  expect(viewed).toHaveLength(4);
  expect(viewedShowsForArtist(viewed, artist.id)).toEqual([4, 3, 2].map(i => ({ id: `show-${i}`, date: "1978-10-03" })));
});

describe("public Relisten links", () => {
  const artistLink = "https://relisten.net/example-artist";
  const date = "1977-05-08";
  const showLink = `${artistLink}/1977/05/08`;
  const source = "a".repeat(26);
  const sourceLink = `${showLink}?source=${source}`;

  it("matches the selected artist, show date and recording source", () => {
    expect(relistenLink(artistLink, artist.slug)).toBe(artistLink);
    expect(relistenLink(showLink, artist.slug, date)).toBe(showLink);
    expect(relistenLink(sourceLink, artist.slug, date, `source_${source}`)).toBe(sourceLink);
    expect(relistenLink(showLink, "a-namesake", date)).toBeNull();
    expect(relistenLink(showLink, artist.slug, "1977-05-09")).toBeNull();
    expect(relistenLink(sourceLink, artist.slug, date, `source_${"b".repeat(26)}`)).toBeNull();
  });

  it("refuses signed, audio and alternate-host URLs", () => {
    for (const url of [
      `${sourceLink}&signature=example`, `${sourceLink}#t=60`, `${sourceLink}/track.mp3`,
      sourceLink.replace("https:", "http:"), sourceLink.replace("relisten.net", "relisten.net.test"),
      sourceLink.replace("relisten.net", "relisten.net:8443"), sourceLink.replace("relisten.net", "user@relisten.net"),
    ]) expect(relistenLink(url, artist.slug, date, `source_${source}`)).toBeNull();
  });
});
