import { describe, expect, it } from "vitest";
import { biographySegments, type BiographyArtistLink } from "./artist-biography";
import { biographyArticleUrl } from "./artist-biography-entities";

const artist = (id: string) => ({ provider: "discogs" as const, id });
const link = (text: string, id: string, name = text): BiographyArtistLink => ({ text, name, artist: artist(id) });

describe("Wikipedia biography links", () => {
  it("links the first whole-word mention, longest name first", () => {
    const text = "Ana Ruizé, then Daniel Ruiz and Ruiz. <b>Ana Ruiz</b> again Ana Ruiz.";
    const segments = biographySegments(text, "Wikipedia", null, [link("Ruiz", "1", "Luis Ruiz"), link("Daniel Ruiz", "2"), link("Ana Ruiz", "3"), link("Absent", "4")]);
    expect(segments.map(segment => segment.text).join("")).toBe(text);
    expect(segments.filter(segment => segment.url).map(segment => [segment.text, segment.name, segment.artist?.id, segment.url]))
      .toEqual([["Daniel Ruiz", "Daniel Ruiz", "2", "https://www.discogs.com/artist/2"],
        ["Ruiz", "Luis Ruiz", "1", "https://www.discogs.com/artist/1"],
        ["Ana Ruiz", "Ana Ruiz", "3", "https://www.discogs.com/artist/3"]]);
  });

  it("leaves other sources and biographies without links as plain text", () => {
    expect(biographySegments("Ana Ruiz", "Last.fm", null, [link("Ana Ruiz", "1")])).toEqual([{ text: "Ana Ruiz" }]);
    expect(biographySegments("Ana Ruiz", "Wikipedia", null, [])).toEqual([{ text: "Ana Ruiz" }]);
  });

  it("asks only for the English article behind a shown Wikipedia biography", () => {
    const profile = (biographySource: string, url: string) => ({ biography: "Text", biographySource, links: [{ label: "Wikipedia biography", url }] });
    expect(biographyArticleUrl(profile("Wikipedia", "https://en.wikipedia.org/wiki/A"))).toBe("https://en.wikipedia.org/wiki/A");
    expect(biographyArticleUrl(profile("Discogs", "https://en.wikipedia.org/wiki/A"))).toBeNull();
    expect(biographyArticleUrl(profile("Wikipedia", "https://fr.wikipedia.org/wiki/A"))).toBeNull();
  });
});
