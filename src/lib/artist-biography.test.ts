// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { aiTextSegments, biographyLinkAction, biographySegments, lastFmArtistName } from "./artist-biography";

describe("artist biographies", () => {
  it("normalizes Discogs paragraphs and links from the reported profile", () => {
    expect(biographySegments("Marty\r\n\rMet [url=https://en.wikipedia.org/wiki/Little_Jimmy_Dickens]Jimmy Dickens[/url] and [a2118004].", "Discogs")).toEqual([
      { text: "Marty\n\nMet " },
      { text: "Jimmy Dickens", url: "https://en.wikipedia.org/wiki/Little_Jimmy_Dickens" },
      { text: " and " }, { text: "Artist on Discogs", url: "https://www.discogs.com/artist/2118004", artist: { provider: "discogs", id: "2118004" }, unnamed: true }, { text: "." }
    ]);
  });
  it("never creates unsafe URLs or interprets HTML", () => {
    const input = '[url=javascript:alert(1)]click[/url] <img src=x onerror=alert(1)> [url=https://evil.example@host.example/]bad[/url]';
    expect(biographySegments(input, "Discogs")).toEqual([{ text: 'click <img src=x onerror=alert(1)> bad' }]);
  });
  it("keeps malformed markup as text and recognizes named and formatted credits", () => {
    expect(biographySegments("[a=Jimmy Dickens] [b]bold[/b] [url=https://x.test]unfinished", "Discogs")).toEqual([
      {text:"Jimmy Dickens",artistName:"Jimmy Dickens",url:"https://www.discogs.com/search/?q=Jimmy+Dickens&type=artist"}, {text:" bold [url=https://x.test]unfinished"}
    ]);
  });
  it.each(["Wikipedia", "MusicBrainz", "Spotify"])("treats %s text as plain text", source => {
    expect(biographySegments("[a123]\rFirst\r\n\r\nSecond <b>literal</b>", source)).toEqual([{text:"[a123]\nFirst\n\nSecond <b>literal</b>"}]);
  });
  it("normalizes visible carriage-return glyphs and renders nested Discogs formatting", () => {
    expect(biographySegments("Marty␍␍Met [url=https://example.org][b]Jimmy[/b] Dickens[/url] and [a2118004].", "discogs")).toEqual([
      {text:"Marty\n\nMet "}, {text:"Jimmy Dickens",url:"https://example.org/"}, {text:" and "}, {text:"Artist on Discogs",url:"https://www.discogs.com/artist/2118004",artist:{provider:"discogs",id:"2118004"},unnamed:true}, {text:"."}
    ]);
  });
  it("renders Monochrome HTML as safe text and links while preserving paragraphs", () => {
    const segments = biographySegments('<p>First &amp; <a href="https://example.org/a"><b>artist</b></a>.</p><p>Second<br>line <a href="javascript:alert(1)">unsafe</a><script>bad()</script></p>', "Monochrome");
    expect(segments).toEqual([{text:"First & "},{text:"artist",url:"https://example.org/a"},{text:".\n\nSecond\nline unsafe"}]);
  });
  it("does not interpret markup-like plain Wikipedia or MusicBrainz text", () => {
    for (const source of ["Wikipedia", "MusicBrainz"]) expect(biographySegments("[b]Literal[/b] <p>text</p>", source)).toEqual([{text:"[b]Literal[/b] <p>text</p>"}]);
  });

  it("decodes cached Last.fm entities and safely renders raw biography paragraphs", () => {
    expect(biographySegments("One &amp; Two &#39;three&#39;", "Last.fm")).toEqual([{text:"One & Two 'three'"}]);
    expect(biographySegments('<p>First &amp; more</p><p>Second <a href="https://example.org">link</a><script>bad()</script></p>', "Last.fm")).toEqual([
      {text:"First & more\n\nSecond "},{text:"link",url:"https://example.org/"}
    ]);
  });

  it("labels ID-only Discogs references with resolved names and falls back when unresolved", () => {
    const text = "Married to [a104680] (1973), see [r5] and [l7] and [a9].";
    expect(biographySegments(text, "Discogs", {a104680: "Lani Hall", r5: "Wrap Your Arms", l7: "A&M (2)"})).toEqual([
      { text: "Married to " },
      { text: "Lani Hall", url: "https://www.discogs.com/artist/104680", artist: { provider: "discogs", id: "104680" } },
      { text: " (1973), see " }, { text: "Wrap Your Arms", url: "https://www.discogs.com/release/5", release: { kind: "release", id: "5" } },
      { text: " and " }, { text: "A&M", url: "https://www.discogs.com/label/7" },
      { text: " and " }, { text: "Artist on Discogs", url: "https://www.discogs.com/artist/9", artist: { provider: "discogs", id: "9" }, unnamed: true }, { text: "." }
    ]);
  });
  it("strips Discogs numeric disambiguation suffixes", () => {
    expect(biographySegments("[a35022]", "Discogs", {a35022: "Herb Alpert (2)"})[0]).toMatchObject({ text: "Herb Alpert" });
    expect(biographySegments("[a1]", "Discogs", {a1: "Boy (3) Band"})[0]).toMatchObject({ text: "Boy (3) Band" });
  });

  it("renders Discogs title-only master and release tags as direct links", () => {
    const text = "[m=1161996] and [M=3830298], see [r=15703], by [a=808].";
    const links = biographySegments(text, "Discogs", { m1161996: "Lamomali", m3830298: "Totem" }).filter(segment => segment.url);
    expect(links).toEqual([
      { text: "Lamomali", url: "https://www.discogs.com/master/1161996", release: { kind: "master", id: "1161996" } },
      { text: "Totem", url: "https://www.discogs.com/master/3830298", release: { kind: "master", id: "3830298" } },
      { text: "release", url: "https://www.discogs.com/release/15703", release: { kind: "release", id: "15703" }, unnamed: true },
      { text: "808", url: "https://www.discogs.com/search/?q=808&type=artist", artistName: "808" },
    ]);
  });

  it("targets Discogs name references in-app, stripping numeric suffixes", () => {
    const [, link] = biographySegments("not the American group, [a=The Dust Brothers].", "Discogs");
    expect(link).toEqual({ text: "The Dust Brothers", url: "https://www.discogs.com/search/?q=The+Dust+Brothers&type=artist", artistName: "The Dust Brothers" });
    expect(biographySegments("[a=Herb Alpert (2)]", "Discogs")[0]).toMatchObject({ artistName: "Herb Alpert" });
    // Release and label name references have no in-app view and stay web links.
    expect(biographySegments("[r=Some Album] [l=Some Label]", "Discogs").filter(s => s.artistName)).toEqual([]);
  });

  it("maps Last.fm and Monochrome artist anchors in HTML biographies", () => {
    const html = '<a href="https://www.last.fm/music/The+Dust+Brothers">A</a> <a href="https://www.last.fm/music/Beck/+wiki">B</a> <a href="https://tracks.monochrome.st/artists/123">C</a> <a href="https://en.wikipedia.org/wiki/X">D</a>';
    const segments = biographySegments(html, "Last.fm");
    expect(segments[0]).toMatchObject({ text: "A", artistName: "The Dust Brothers" });
    expect(segments[2]).toMatchObject({ text: "B", url: "https://www.last.fm/music/Beck/+wiki" });
    expect(segments[2].artistName).toBeUndefined();
    expect(segments[4]).toMatchObject({ text: "C", artist: { provider: "monochrome", id: "123" } });
    expect(segments[6].artist ?? segments[6].artistName).toBeUndefined();
    expect(lastFmArtistName("https://www.last.fm/music/AC%2FDC")).toBe("AC/DC");
    expect(lastFmArtistName("https://example.org/music/X")).toBeUndefined();
  });

  it("routes clicks in-app when a handler exists and to the browser otherwise", () => {
    const name = { text: "The Dust Brothers", url: "https://www.discogs.com/search/?q=x&type=artist", artistName: "The Dust Brothers" };
    expect(biographyLinkAction(name, { artistName: true })).toEqual({ kind: "artistName", name: "The Dust Brothers" });
    expect(biographyLinkAction(name, {})).toEqual({ kind: "url", url: name.url });
    const ref = { text: "x", url: "https://www.discogs.com/artist/1", artist: { provider: "discogs" as const, id: "1" } };
    expect(biographyLinkAction(ref, { artist: true })).toEqual({ kind: "artist", artist: ref.artist });
    expect(biographyLinkAction(ref, {})).toEqual({ kind: "url", url: ref.url });
    expect(biographyLinkAction({ text: "plain" }, { artist: true, artistName: true })).toBeNull();
  });

  it("routes release and master references in-app, keeps labels external, and falls back to a neutral word", () => {
    const [, release, , label] = biographySegments("see [r9] and [l7].", "Discogs");
    expect(release).toMatchObject({ text: "release", unnamed: true, release: { kind: "release", id: "9" } });
    expect(biographyLinkAction(release!, { release: true })).toEqual({ kind: "release", release: { kind: "release", id: "9" } });
    expect(biographyLinkAction(release!, {})).toEqual({ kind: "url", url: "https://www.discogs.com/release/9" });
    expect(label).toMatchObject({ url: "https://www.discogs.com/label/7" });
    expect(label!.release).toBeUndefined();
    expect(biographyLinkAction(label!, { release: true })).toEqual({ kind: "url", url: "https://www.discogs.com/label/7" });
  });
});

describe("the Wikipedia credit in YouTube Music biographies", () => {
  const text = (value: string) => biographySegments(value, "youtube").map(segment => segment.text).join("");
  it("replaces shortened dead addresses with a short credit and a working licence link", () => {
    const raw = "She sang with his orchestra.\n\nFrom Wikipedia (https://en.wikipedia.org/wiki/Some_Sin...) under Creative Commons Attribution CC-BY-SA 3.0 (http://creativecommons.org/licenses/b...)";
    const segments = biographySegments(raw, "youtube");
    expect(text(raw)).toBe("She sang with his orchestra.\n\nFrom Wikipedia, CC BY-SA 3.0");
    expect(segments.filter(segment => segment.url).map(segment => [segment.text, segment.url])).toEqual([
      ["CC BY-SA 3.0", "https://creativecommons.org/licenses/by-sa/3.0/"],
    ]);
  });
  it("links the article when its address is complete, brackets included", () => {
    const segments = biographySegments("A band.\n\nFrom Wikipedia (https://en.wikipedia.org/wiki/Example_(band)) under Creative Commons Attribution CC-BY-SA 3.0 (http://creativecommons.org/licenses/by-sa/3.0/legalcode)", "youtube");
    expect(segments.find(segment => segment.text === "Wikipedia")?.url).toBe("https://en.wikipedia.org/wiki/Example_(band)");
  });
  it("leaves a biography that only mentions Wikipedia alone", () => {
    const raw = "From Wikipedia (https://en.wikipedia.org/wiki/X) he learned nothing.";
    expect(text(raw)).toBe(raw);
  });
});

describe("artists named in a text written by AI", () => {
  const links = (text: string, names: string[], self: string[] = ["Han Seo-Bin"]) => aiTextSegments(text, names, self).filter(segment => segment.artistName).map(segment => segment.artistName);
  it("links the first whole mention only, longer names first, and keeps the text as it is", () => {
    const text = "Han Seo-Bin led The Harbour Nine and Harbour. Harbour and The Harbour Nine toured.";
    const segments = aiTextSegments(text, ["Harbour", "The Harbour Nine"], ["Han Seo-Bin"]);
    expect(segments).toEqual([{ text: "Han Seo-Bin led " }, { text: "The Harbour Nine", artistName: "The Harbour Nine" }, { text: " and " },
      { text: "Harbour", artistName: "Harbour" }, { text: ". Harbour and The Harbour Nine toured." }]);
    // A part of a longer name is not a mention of its own.
    expect(links("The Harbour Nine. The Harbour Nine again.", ["The Harbour Nine", "Harbour"])).toEqual(["The Harbour Nine"]);
    expect(links("Harbourside is a place.", ["Harbour"])).toEqual([]);
  });
  it("links no missing name, not the artist, and no part of the artist's name", () => {
    expect(links("Han Seo-Bin sings. Han Seo-Bin writes.", ["Somebody", "han seo-bin", "Han", ""])).toEqual([]);
    expect(links("한서빈 played with Harbour Nine.", ["한서빈", "Harbour Nine"], ["Han Seo-Bin", "한서빈"])).toEqual(["Harbour Nine"]);
  });
  it("handles other scripts, at most eight links, and markup as plain text", () => {
    expect(links("Она пела с группой «Синий Причал».", ["Синий Причал"])).toEqual(["Синий Причал"]);
    expect(links("작은항구, 푸른등대 bandmates", ["작은항구", "푸른등대"])).toEqual(["작은항구", "푸른등대"]);
    const many = Array.from({ length: 12 }, (_, i) => `Band${String.fromCharCode(65 + i)}`);
    expect(links(many.join(", "), many)).toEqual(many.slice(0, 8));
    expect(aiTextSegments("<b>Harbour</b> [x](y)", ["Harbour"], [])).toEqual([{ text: "<b>" }, { text: "Harbour", artistName: "Harbour" }, { text: "</b> [x](y)" }]);
    expect(aiTextSegments("Old text.", [], [])).toEqual([{ text: "Old text." }]);
  });
});
