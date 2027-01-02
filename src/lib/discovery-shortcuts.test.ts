import { describe, expect, it } from "vitest";
import { discoveryShortcut } from "./discovery-shortcuts";

const all = ["concerts", "radio", "works", "places"] as const;
describe("explicit discovery shortcuts", () => {
  it.each([
    ["CONCERTS by  Night River", "concerts", "Night River"],
    ["Venues played by Night River", "concerts", "Night River"],
    ["Compositions by Dvořák", "works", "Dvořák"],
    ["Works by 李煥之", "works", "李煥之"],
    ["Artists from São Paulo", "places", "São Paulo"],
    ["Musicians in Reykjavík", "places", "Reykjavík"],
  ])("keeps the name in %s", (query, destination, draft) => {
    expect(discoveryShortcut(query, all)).toMatchObject({ destination, draft });
    expect(discoveryShortcut(query, [])).toBeNull();
  });

  it("opens Concerts on its venues view for a venue question", () => {
    expect(discoveryShortcut("Venues played by Night River", all)?.target).toEqual({ venues: true });
  });

  it("offers an artist and song only when both are explicit", () => {
    expect(discoveryShortcut("Live versions of Prélude by The Trio", all)).toMatchObject({
      destination: "concerts", draft: "The Trio", target: { song: "Prélude" },
    });
    expect(discoveryShortcut("Live versions of Stand By Me by The Trio", all)).toBeNull();
    expect(discoveryShortcut("Live versions of Prélude by The Trio", ["works"])).toBeNull();
  });

  it("prefills a genre and a place without treating audience size as a genre tag", () => {
    for (const query of ["folk artists in Chile", "Most popular folk musicians from Chile"]) {
      expect(discoveryShortcut(query, all)).toEqual({
        destination: "places", draft: "Chile", target: { genre: "folk" }, label: "Browse folk artists in Chile",
      });
      expect(discoveryShortcut(query, ["concerts", "works"])).toBeNull();
    }
    expect(discoveryShortcut("popular artists in Japan", all)?.target).toBeUndefined();
    expect(discoveryShortcut("artists in " + "a".repeat(101), all)).toBeNull();
    expect(discoveryShortcut("b".repeat(81) + " artists from Colombia", all)).toBeNull();
  });

  it("recognizes exact country names or codes and leaves other searches alone", () => {
    expect(discoveryShortcut("Radio stations in Canada", all)?.target).toEqual({ country: "CA" });
    expect(discoveryShortcut("radio stations in jp", all)?.target).toEqual({ country: "JP" });
    for (const query of ["Live", "Radiohead", "The Works", "Radio stations in Atlantis", "Works by https://example.org",
      "Live at the Royal Hall", "Concerts for", "Concerts by " + "a".repeat(121)]) {
      expect(discoveryShortcut(query, all)).toBeNull();
    }
  });
});
