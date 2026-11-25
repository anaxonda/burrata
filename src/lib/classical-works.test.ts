import { describe, expect, it } from "vitest";
import { classicalAlbumProgrammes, classicalWorkPerformances, classicalWorkPlacement, classicalWorksByComposer, findClassicalWorks, parseTitleWork } from "./classical-works";
import type { Track } from "./types";

const id = (number: number) => `00000000-0000-4000-8000-${String(number).padStart(12, "0")}`;

function catalog(part: number, position = part, event = 3, conductor = 4): Track {
  const release = id(1), recording = id(100 + position);
  const providerId = `musicbrainz:${release}:1:${position}:1:${recording}`;
  return {
    id: `catalog:${providerId}`, providerId, provider: "catalog", sourceUrl: `https://musicbrainz.org/release/${release}`,
    title: `Movement ${part}`, artist: "Orchestra", album: "The symphonies", favorite: false,
    provenance: {
      sourceKind: "catalog", catalogProvider: "musicbrainz", releaseId: release, recordingId: recording,
      classicalWork: {
        id: id(20 + part), parentId: id(2), title: "Symphony No. 5, Op. 67", movement: `Movement ${part}`, classical: true,
        composers: [{ id: id(5), name: "Lúdwíg van Beethoven" }], partNumber: part, partTotal: 2,
        performanceEventId: event ? id(event) : null,
      },
      recordingRelations: [
        { type: "orchestra", artist: { id: id(6), name: "Orchestra" } },
        { type: "conductor", artist: { id: id(conductor), name: `Conductor ${conductor}` } },
      ],
    },
  };
}

function local(part: number, localPath = `/music/album/${part}.flac`): Track {
  return {
    id: `local:${localPath}`, provider: "local", providerId: localPath, sourceUrl: "", localPath,
    title: `Mov. ${part}`, artist: "Soloist", album: "The sonatas", favorite: false,
    provenance: {
      source: "local file tags",
      embeddedClassical: {
        version: 1, work: "Sonata", workId: id(40 + part), movement: `Mov. ${part}`, movementNumber: part,
        movementTotal: 2, composers: ["Composer"],
      },
    },
  };
}

describe("classical album programmes", () => {
  it("groups the same work by evidenced performance and preserves exact album occurrences and movement order", () => {
    const tracks = [catalog(1), catalog(2), catalog(1, 3, 7), catalog(2, 4, 7)];
    const groups = classicalAlbumProgrammes(tracks);
    expect(groups.map(group => [group.startIndex, group.complete])).toEqual([[0, true], [2, true]]);
    expect(groups[0]?.tracks).toEqual(tracks.slice(0, 2));
    expect(groups[0]?.tracks[0]).toBe(tracks[0]);
    expect(groups[1]?.tracks).toEqual(tracks.slice(2));
  });

  it("keeps separate performances, unverified sources, gaps and manual edits as individual recordings", () => {
    expect(classicalAlbumProgrammes([catalog(1, 1, 0), catalog(2, 2, 0)])).toEqual([]);
    expect(classicalAlbumProgrammes([catalog(1, 1, 3), catalog(2, 2, 7)])).toEqual([]);
    expect(classicalAlbumProgrammes([catalog(1, 1, 3, 4), catalog(2, 2, 3, 8)])).toEqual([]);
    expect(classicalAlbumProgrammes([catalog(2, 2), catalog(1, 1)])).toEqual([]);
    expect(classicalAlbumProgrammes([catalog(1, 1), catalog(3, 2)])).toEqual([]);
    const first = catalog(1);
    expect(classicalWorkPlacement({ ...first, provenance: { ...first.provenance as object, manualFields: { title: true } } })).toBeNull();
    expect(classicalWorkPlacement({ ...first, sourceUrl: "https://example.test/release" })).toBeNull();
    expect(classicalWorkPlacement({ ...first, provider: "import" })).toBeNull();
  });

  it("accepts complete authored movement tags within one local album and never codes them as catalog proof", () => {
    const tracks = [local(1), local(2)];
    const [group] = classicalAlbumProgrammes(tracks);
    expect(group?.source).toBe("fileTags");
    expect(group?.tracks).toEqual(tracks);
    expect(classicalAlbumProgrammes([local(1), local(2, "/music/another/2.flac")])).toEqual([]);
    expect(classicalAlbumProgrammes([local(1), { ...local(2), artist: "Another soloist" }])).toEqual([]);
  });
});

describe("Works search", () => {
  it("uses the parent work identity and finds it by composer, title or catalog number", () => {
    const rows = [catalog(1), catalog(2), catalog(1, 3, 7), catalog(2, 4, 7), local(1)];
    for (const query of ["beethoven", "symphony 5", "Op. 67", "op 67 beethoven"]) {
      expect(findClassicalWorks(rows, query)).toEqual([
        expect.objectContaining({ key: `musicbrainz:${id(2)}`, tracks: rows.slice(0, 4) }),
      ]);
    }
    expect(findClassicalWorks(rows, "Sonata")).toEqual([expect.objectContaining({ source: "fileTags", title: "Sonata" })]);
    expect(findClassicalWorks(rows, "Concerto")).toEqual([]);
  });
});

function saved(title: string, artist: string, extra: Partial<Track> = {}, provenance: Record<string, unknown> = {}): Track {
  const id = `${extra.provider ?? "spotify"}:${title}:${artist}`;
  return {
    id, provider: "spotify", providerId: id, sourceUrl: "", title, artist, album: "Album", favorite: false,
    ...extra, provenance,
  };
}

describe("title-recognised works", () => {
  it("parses English and German catalogue titles into work, catalogue and movement", () => {
    expect(parseTitleWork("Cello Suite No. 1 in G Major, BWV 1007: I. Prélude")).toMatchObject({
      catalogue: "bwv 1007", catalogueLabel: "BWV 1007", title: "Cello Suite No. 1 in G Major, BWV 1007", movement: "Prélude", part: 1,
    });
    expect(parseTitleWork("Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro")).toMatchObject({
      catalogue: "k 551", title: "Symphonie Nr.41 in C-dur KV 551 (Jupiter)", movement: "Molto Allegro", part: 4,
    });
    expect(parseTitleWork("Concerto for Violin in G Minor, RV 315 'L'estate': III. Presto")).toMatchObject({
      catalogue: "rv 315", title: "Concerto for Violin in G Minor, RV 315 'L'estate'", movement: "Presto", part: 3,
    });
    expect(parseTitleWork("Unaccompanied Cello Suite No. 6 in D Major, BWV 1012: Gavotte I & II")).toMatchObject({
      catalogue: "bwv 1012", movement: "Gavotte I & II", part: null,
    });
    expect(parseTitleWork("J.S. Bach: The Well-Tempered Clavier, Book 1: Prelude No. 1 in C Major, BWV 846/1")).toMatchObject({
      catalogue: "bwv 846", title: "The Well-Tempered Clavier, Book 1, BWV 846", movement: "Prelude No. 1 in C Major", part: 1,
      prefixComposer: "J.S. Bach",
    });
    expect(parseTitleWork("Suite No. 6 in D major, BWV 1012: [1] Prélude")).toMatchObject({ part: 1, movement: "Prélude" });
    expect(parseTitleWork("Piano Sonata in C Major, Hob. XVI:50: I. Allegro")).toMatchObject({ catalogue: "hob xvi 50", catalogueLabel: "Hob. XVI:50" });
    expect(parseTitleWork("È la fede delle femmine")).toBeNull();
    expect(parseTitleWork("Zamba- Alberto Ginastera")).toBeNull();
    expect(parseTitleWork("Mixed BWV 1007 and K. 525")).toBeNull();
  });

  it("places tracks by composer and catalogue number, taking the composer from a matching credit or the catalogue", () => {
    const ma = saved("Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", { album: "Bach: Unaccompanied Cello Suites" });
    expect(classicalWorkPlacement(ma)).toMatchObject({
      key: "title:bach|bwv 1007", source: "title", composers: ["Johann Sebastian Bach"], performers: ["Yo-Yo Ma"], part: 1, movement: "Prélude",
    });
    // Subsonic pattern A: performer-only credit, composer inferred from KV.
    const bernstein = saved("Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro", "Wiener Philarmoniker - Leonard Bernstein", { provider: "subsonic" });
    expect(classicalWorkPlacement(bernstein)).toMatchObject({
      key: "title:mozart|k 551", composers: ["Wolfgang Amadeus Mozart"], performers: ["Wiener Philarmoniker - Leonard Bernstein"], part: 4,
    });
    // Subsonic pattern B: composer in artist, performers in album artist.
    const vivaldi = saved("Concerto for Violin in G Minor, RV 315 'L'estate': III. Presto", "Antonio Vivaldi", {
      provider: "subsonic", albumArtist: "Antonio Vivaldi; I Musici, Pina Carmirelli",
    }, { artistCredits: [{ name: "Antonio Vivaldi", role: "artist" }] });
    expect(classicalWorkPlacement(vivaldi)).toMatchObject({
      key: "title:vivaldi|rv 315", composers: ["Antonio Vivaldi"], performers: ["I Musici", "Pina Carmirelli"],
    });
    // Op. alone implies nothing: only an explicit server composer places it.
    const tchaikovsky = saved("Violin Concerto in D major, Op. 35: III. Finale: Allegro vivacissimo", "Itzhak Perlman", { provider: "subsonic" });
    expect(classicalWorkPlacement(tchaikovsky)).toBeNull();
    expect(classicalWorkPlacement({ ...tchaikovsky, provenance: { composers: ["Pyotr Ilyich Tchaikovsky"] } })).toMatchObject({
      key: "title:pyotr ilyich tchaikovsky|op 35", composers: ["Pyotr Ilyich Tchaikovsky"], performers: ["Itzhak Perlman"],
    });
    expect(classicalWorkPlacement({ ...tchaikovsky, provider: "jellyfin", provenance: { composerCredits: [{ name: "Pyotr Ilyich Tchaikovsky", role: "composer" }] } }))
      .toMatchObject({ key: "title:pyotr ilyich tchaikovsky|op 35" });
    expect(classicalWorkPlacement(saved("È la fede delle femmine", "Wiener Philarmoniker - James Levine"))).toBeNull();
    expect(classicalWorkPlacement({ ...ma, provenance: { manualFields: { title: true } } })).toBeNull();
  });

  it("groups works under composers in catalogue order and splits performances", () => {
    const rows = [
      saved("Cello Suite No. 2 in D Minor, BWV 1008: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", { album: "Suites" }),
      saved("Cello Suite No. 1 in G Major, BWV 1007: II. Allemande", "Johann Sebastian Bach, Yo-Yo Ma", { album: "Suites", trackNumber: 2 }),
      saved("Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", { album: "Suites", trackNumber: 1 }),
      saved("Bach: Cello Suite No. 1 in G Major, BWV 1007: I. Prelude", "Mischa Maisky", { album: "Maisky plays Bach" }),
      saved("Symphony No. 41 in C Major, K. 551 \"Jupiter\": IV. Molto allegro", "Wolfgang Amadeus Mozart, Karl Böhm"),
    ];
    const works = findClassicalWorks(rows);
    const groups = classicalWorksByComposer(works);
    expect(groups.map(group => [group.name, group.works.map(work => work.catalogue)])).toEqual([
      ["Johann Sebastian Bach", ["BWV 1007", "BWV 1008"]],
      ["Wolfgang Amadeus Mozart", ["K. 551"]],
    ]);
    expect(findClassicalWorks(rows, "bwv 1008")).toHaveLength(1);
    const suite = works.find(work => work.key === "title:bach|bwv 1007")!;
    expect(suite.source).toBe("title");
    const performances = classicalWorkPerformances(suite);
    expect(performances.map(performance => [performance.performers, performance.album, performance.movementCount])).toEqual([
      [["Mischa Maisky"], "Maisky plays Bach", 1],
      [["Yo-Yo Ma"], "Suites", 2],
    ].sort((a, b) => String(a[1]).localeCompare(String(b[1]))));
    expect(performances.find(performance => performance.album === "Suites")!.tracks.map(track => track.title)).toEqual([
      "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude",
      "Cello Suite No. 1 in G Major, BWV 1007: II. Allemande",
    ]);
  });
});

describe("title-recognised works across composers", () => {
  it.each([
    ["Nocturne in E-Flat Major, Op. 9 No. 2", "Frédéric Chopin, Arthur Rubinstein", "title:frederic chopin|op 9", "Frédéric Chopin", 2, ["Arthur Rubinstein"]],
    ["Chopin: Nocturne in E-Flat Major, Op. 9 No. 2", "Arthur Rubinstein", "title:frederic chopin|op 9", "Frédéric Chopin", 2, ["Arthur Rubinstein"]],
    ["Für Elise, WoO 59", "Ludwig van Beethoven, Lang Lang", "title:ludwig van beethoven|woo 59", "Ludwig van Beethoven", null, ["Lang Lang"]],
    ["Suite bergamasque, L. 75: III. Clair de lune", "Alexis Weissenberg", "title:debussy|l 75", "Claude Debussy", 3, ["Alexis Weissenberg"]],
    ["Minuet in G Major, BWV Anh. 114", "Johann Sebastian Bach, Glenn Gould", "title:bach|bwv anh 114", "Johann Sebastian Bach", null, ["Glenn Gould"]],
    ["The Planets, Op. 32: IV. Jupiter, the Bringer of Jollity", "Gustav Holst, The London Symphony Orchestra, André Previn", "title:gustav holst|op 32", "Gustav Holst", 4, ["The London Symphony Orchestra", "André Previn"]],
    ["Piano Sonata No. 21 in B-Flat Major, D. 960: I. Molto moderato", "Franz Schubert, Alfred Brendel", "title:schubert|d 960", "Franz Schubert", 1, ["Alfred Brendel"]],
    ["Trumpet Concerto in E-Flat Major, Hob. VIIe:1: III. Allegro", "Joseph Haydn, Wynton Marsalis", "title:haydn|hob viie 1", "Joseph Haydn", 3, ["Wynton Marsalis"]],
  ])("%s", (title, artist, key, composer, part, performers) => {
    expect(classicalWorkPlacement(saved(title, artist))).toMatchObject({ key, composers: [composer], part, performers, source: "title" });
  });

  it("does not guess a composer for unknown performers with an opus number only", () => {
    expect(classicalWorkPlacement(saved("Spiegel im Spiegel, Op. 1", "Tasmin Little, Martin Roscoe"))).toBeNull();
    expect(classicalWorkPlacement(saved("Clair de lune", "Claude Debussy, Isao Tomita"))).toBeNull();
  });
});
