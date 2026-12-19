import { describe, expect, it } from "vitest";
import { formatDateRange, groupRelationships, mapRelationship, providerStatusChips } from "./artist-relationships";
import type { ArtistCollaboration } from "./artist-types";

const disiz = { provider: "musicbrainz", id: "disiz" } as const;
export const rel = (provider: "musicbrainz" | "discogs", id: string, name: string, role: string, description?: string | null, date?: string | null): ArtistCollaboration => ({
  credits: [
    { name: "Disiz", artist: disiz, role: "artist", sourceUrl: "https://musicbrainz.org/artist/disiz" },
    { name: name, artist: { provider, id }, role, sourceUrl: `https://${provider}.test/${id}` },
  ],
  description, date, sourceUrl: "https://musicbrainz.org/artist/disiz",
});
export const disizFixture = [
  rel("musicbrainz", "fd", "Fuck Dat", "founder", "Relationship direction: forward"),
  rel("musicbrainz", "sm", "Sérigne M'Baye Gueye", "is person", "Relationship direction: backward"),
  rel("musicbrainz", "rag", "Rimeurs à Gages", "member of band", "Relationship direction: forward"),
  rel("musicbrainz", "os", "One Shot", "member of band", "Relationship direction: forward"),
  rel("discogs", "77", "One Shot", "Group member of", "Active relationship"),
  rel("discogs", "78", "Rimeurs A Gages", "Group member of", "Former relationship"),
];

describe("artist relationships", () => {
  it("groups labels, aliases, name variations, dates and attributes", () => {
    const label: ArtistCollaboration = {
      credits: [
        { name: "Disiz", artist: disiz, role: "artist", sourceUrl: "https://musicbrainz.org/artist/disiz" },
        { name: "Deep Records", artist: null, role: "label recording contract", sourceUrl: "https://musicbrainz.org/label/l1" },
      ],
      date: "2001 / 2004", attributes: ["lead vocals"], sourceUrl: "https://musicbrainz.org/artist/disiz",
    };
    const variation: ArtistCollaboration = {
      credits: [
        { name: "Disiz", artist: disiz, role: "artist", sourceUrl: "https://www.discogs.com/artist/5" },
        { name: "Disiz La Peste", artist: null, role: "name variation", sourceUrl: "https://www.discogs.com/artist/5" },
      ],
      description: "Relationship direction: forward", sourceUrl: "https://www.discogs.com/artist/5",
    };
    const groups = groupRelationships([label, variation, rel("discogs", "9", "Alias", "is person", "Relationship direction: forward")]);
    expect(groups.map(g => g.label)).toEqual(["Also known as", "Signed to / labels"]);
    expect(groups[0].entries.map(e => e.name)).toEqual(["Alias", "Disiz La Peste"]);
    expect(groups[0].entries[1].attributes).toEqual(["Name variation"]);
    expect(groups[0].entries[1].sources[0].provider).toBe("discogs");
    expect(groups[1].entries[0]).toMatchObject({ dates: "2001–2004", attributes: ["Lead vocals"] });
  });
  it("groups, phrases and de-duplicates the Disiz fixture", () => {
    const groups = groupRelationships(disizFixture);
    expect(groups.map(g => g.label)).toEqual(["Member of", "Founded", "Real name / Legal identity"]);
    const memberOf = groups[0].entries;
    expect(memberOf.map(e => e.name)).toEqual(["One Shot", "Rimeurs à Gages"]);
    expect(memberOf[0].sources.map(s => s.provider)).toEqual(["musicbrainz", "discogs"]);
    expect(memberOf[1].attributes).toEqual(["Former"]);
    expect(groups[1].entries[0].name).toBe("Fuck Dat");
  });
  it("uses direction for perspective", () => {
    expect(mapRelationship("member of band", "backward").label).toBe("Members");
    expect(mapRelationship("founder", "backward").label).toBe("Founded by");
    expect(mapRelationship("is person", "forward").label).toBe("Also known as");
    expect(mapRelationship("Member", null).label).toBe("Members");
  });
  it("puts unknown types in Other with a humanized label", () => {
    const groups = groupRelationships([rel("musicbrainz", "x", "Y", "named_after", null)]);
    expect(groups[0].label).toBe("Other relationships");
    expect(groups[0].entries[0].attributes).toEqual(["Named after"]);
  });
  it("formats date ranges", () => {
    expect(formatDateRange(null)).toBeNull();
    expect(formatDateRange("Unknown")).toBeNull();
    expect(formatDateRange("2001/2008")).toBe("2001–2008");
    expect(formatDateRange("2001/")).toBe("since 2001");
    expect(formatDateRange("2001")).toBe("2001");
  });
  it("shows warnings only on failure", () => {
    const chips = providerStatusChips([
      { provider: "musicbrainz", status: "available", detail: "ok" },
      { provider: "discogs", status: "unavailable", detail: "Relationship request failed." },
      { provider: "x", status: "not linked", detail: "" },
    ]);
    expect(chips.map(c => [c.ok, c.label])).toEqual([[true, "MusicBrainz ✓"], [false, "Discogs: Relationship request failed."]]);
  });
});

import { overviewRelationships } from "./artist-relationships";
describe("overviewRelationships", () => {
  const item = (name: string, role: string, url: string, extra: Record<string, unknown> = {}) => ({
    credits: [{ name: "Self", role: "artist", sourceUrl: "" }, { name, role, sourceUrl: url }], description: "", sourceUrl: url, ...extra,
  }) as never;
  it("groups members, part-of and projects, merges providers and drops aliases and labels", () => {
    const groups = overviewRelationships([
      item("Ann", "member", "https://musicbrainz.org/artist/a", { date: "1990 – 1995" }),
      item("Ann", "member", "https://www.discogs.com/artist/1"),
      item("Bob", "member", "https://musicbrainz.org/artist/b"),
      item("The Band", "member of band", "https://musicbrainz.org/artist/c", { description: "direction: forward" }),
      item("Duo", "collaboration", "https://musicbrainz.org/artist/d"),
      item("Alias", "is person", "https://musicbrainz.org/artist/e"),
      item("Label", "label founder", "https://musicbrainz.org/label/f"),
      item("Odd", "something new", "https://musicbrainz.org/artist/g"),
    ]);
    expect(groups.map(group => group.key)).toEqual(["members", "part-of", "projects"]);
    const members = groups[0]!.entries;
    expect(members.map(entry => entry.name)).toEqual(["Bob", "Ann"]);
    expect(members[1]!.former).toBe(true);
    expect(members[1]!.sources.map(source => source.provider).sort()).toEqual(["discogs", "musicbrainz"]);
    expect(groups[2]!.entries.map(entry => entry.name)).toEqual(["Duo", "Odd"]);
  });
});
