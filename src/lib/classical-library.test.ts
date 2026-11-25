import { describe, expect, it } from "vitest";
import { buildClassicalIndex, classicalEntries, movementLabel, workForm, workMusicalKey } from "./classical-library";
import { composerIdentity } from "./classical-works";
import type { Track } from "./types";

const id = (number: number) => `00000000-0000-4000-8000-${String(number).padStart(12, "0")}`;

describe("composer identity", () => {
  it("merges catalogue, known and sort-name spellings of one composer", () => {
    for (const name of ["J.S. Bach", "Johann Sebastian Bach", "Bach, Johann Sebastian", "Bach", "JS Bach"]) {
      expect(composerIdentity(name)).toEqual({ key: "bach", name: "Johann Sebastian Bach" });
    }
    for (const name of ["Ludwig van Beethoven", "Beethoven, Ludwig van", "L. van Beethoven", "Beethoven"]) {
      expect(composerIdentity(name)?.key).toBe("ludwig van beethoven");
    }
    expect(composerIdentity("Fryderyk Chopin")).toEqual({ key: "frederic chopin", name: "Frédéric Chopin" });
    expect(composerIdentity("Händel, Georg Friedrich")?.key).toBe("handel");
    // Other members of a family stay separate.
    expect(composerIdentity("Carl Philipp Emanuel Bach")?.key).not.toBe("bach");
    expect(composerIdentity("C.P.E. Bach")?.key).not.toBe("bach");
    expect(composerIdentity("Pärt, Arvo")).toEqual({ key: "arvo part", name: "Arvo Pärt" });
    expect(composerIdentity("")).toBeNull();
  });
});

function tagged(composer: string, work: string, part: number, total: number, album: string, artist: string, extra: Record<string, unknown> = {}): Track {
  const path = `/music/${album}/${part}.flac`;
  return {
    id: `local:${path}`, provider: "local", providerId: path, sourceUrl: "", localPath: path, title: `Part ${part}`,
    artist, album, favorite: false, provenance: {
      source: "local file tags", ...extra,
      embeddedClassical: { version: 1, work, movement: `Part ${part}`, movementNumber: part, movementTotal: total, composers: [composer] },
    },
  };
}

function catalog(part: number, composer: { id: string; name: string }, workTitle: string, recording: number): Track {
  const release = id(1), recordingId = id(100 + recording);
  const providerId = `musicbrainz:${release}:1:${recording}:1:${recordingId}`;
  return {
    id: `catalog:${providerId}`, providerId, provider: "catalog", sourceUrl: `https://musicbrainz.org/release/${release}`,
    title: `Movement ${part}`, artist: "Ensemble", album: "Catalog album", favorite: false,
    provenance: {
      sourceKind: "catalog", catalogProvider: "musicbrainz", releaseId: release, recordingId,
      classicalWork: { id: id(20 + part), parentId: id(2), title: workTitle, movement: `Movement ${part}`, classical: true, composers: [composer], partNumber: part, partTotal: 3 },
      recordingRelations: [{ type: "orchestra", artist: { id: id(6), name: "Ensemble" } }],
    },
  };
}

describe("classical index", () => {
  it("joins spellings credited with one MusicBrainz composer ID and keeps the ID for provider links", () => {
    const mb = { id: id(7), name: "Arvo Pärt" };
    const rows = [
      catalog(1, mb, "Tabula Rasa", 1), catalog(2, mb, "Tabula Rasa", 2),
      tagged("A. Pärt", "Fratres", 1, 1, "fratres", "Kremer"),
    ];
    // "A. Pärt" folds to another key; the shared MBID merges it only when a credit carries it.
    const separate = buildClassicalIndex(classicalEntries(rows));
    expect(separate.composers.map(composer => composer.name)).toEqual(["A. Pärt", "Arvo Pärt"]);
    const linked = tagged("A. Pärt", "Fratres", 1, 1, "fratres", "Kremer", { catalog: { artists: [{ provider: "musicbrainz", id: id(7), name: "A. Pärt" }] } });
    const index = buildClassicalIndex(classicalEntries([...rows.slice(0, 2), linked]));
    expect(index.composers).toHaveLength(1);
    expect(index.composers[0]).toMatchObject({ musicbrainzId: id(7), recordingCount: 2, aliases: ["A. Pärt"] });
    expect(index.composers[0]!.works.map(work => work.title)).toEqual(["Fratres", "Tabula Rasa"]);
  });

  it("merges a work across sources by catalogue number and orders complete recordings first", () => {
    const rows = [
      tagged("Bach, Johann Sebastian", "Cello Suite No. 1, BWV 1007", 1, 2, "partial", "Fournier"),
      tagged("Johann Sebastian Bach", "Cello Suite No. 1, BWV 1007", 1, 2, "complete", "Casals"),
      tagged("Johann Sebastian Bach", "Cello Suite No. 1, BWV 1007", 2, 2, "complete", "Casals"),
      { id: "spotify:x", provider: "spotify", providerId: "x", sourceUrl: "", favorite: false, provenance: {},
        title: "Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", artist: "Johann Sebastian Bach, Yo-Yo Ma", album: "Six Suites" },
    ] satisfies Track[];
    const index = buildClassicalIndex(classicalEntries(rows));
    expect(index.composers.map(composer => [composer.key, composer.works.length, composer.recordingCount])).toEqual([["bach", 1, 3]]);
    const [work] = index.composers[0]!.works;
    expect(work).toMatchObject({ key: "bach|c:bwv 1007", catalogue: "BWV 1007", form: "Suite", hasComplete: true, fromTitles: false });
    expect(work!.recordings.map(recording => [recording.performers[0], recording.complete, recording.movementCount, recording.movementTotal]))
      .toEqual([["Casals", true, 2, 2], ["Fournier", false, 1, 2], ["Yo-Yo Ma", false, 1, null]]);
  });
});

describe("work descriptors", () => {
  it("names the form, key and numbered movements", () => {
    expect(workForm("Cello Suite No. 1 in G Major, BWV 1007")).toBe("Suite");
    expect(workForm("Concerto for Violin in G Minor, RV 315 'L'estate'")).toBe("Concerto");
    expect(workForm("Symphonie Nr.41 in C-dur KV 551 (Jupiter)")).toBe("Symphony");
    expect(workForm("Für Elise, WoO 59")).toBeNull();
    expect(workMusicalKey("Nocturne in E-Flat Major, Op. 9")).toBe("E♭ major");
    expect(workMusicalKey("Symphonie Nr.41 in C-dur KV 551")).toBe("C major");
    expect(workMusicalKey("Sonata in F-sharp minor")).toBe("F♯ minor");
    expect(workMusicalKey("Sonata in Es-Dur")).toBe("E♭ major");
    expect(workMusicalKey("Live in Berlin")).toBeNull();
    expect(movementLabel(1, "Prélude")).toBe("I. Prélude");
    expect(movementLabel(4, "4. Molto Allegro")).toBe("4. Molto Allegro");
    expect(movementLabel(2, "II. Allemande")).toBe("II. Allemande");
    expect(movementLabel(null, "Gavotte I & II")).toBe("Gavotte I & II");
  });
});
