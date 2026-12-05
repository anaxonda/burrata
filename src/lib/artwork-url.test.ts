import { describe, expect, it } from "vitest";
import { highResArtworkSources, highResArtworkUrl } from "./artwork-url";

describe("highResArtworkUrl", () => {
  it("upgrades Spotify thumbnails to 640px", () => {
    expect(highResArtworkUrl("https://i.scdn.co/image/ab67616d00001e02abc123")).toBe("https://i.scdn.co/image/ab67616d0000b273abc123");
    expect(highResArtworkUrl("https://i.scdn.co/image/ab67616d00004851abc123")).toBe("https://i.scdn.co/image/ab67616d0000b273abc123");
    expect(highResArtworkUrl("https://i.scdn.co/image/ab67616d0000b273abc123")).toBe("https://i.scdn.co/image/ab67616d0000b273abc123");
  });
  it("upgrades Google image sizes and keeps other flags", () => {
    expect(highResArtworkUrl("https://lh3.googleusercontent.com/abc=w120-h120-l90-rj")).toBe("https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj");
    expect(highResArtworkUrl("https://lh3.googleusercontent.com/abc=w226-h226-s-l90-rj")).toBe("https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj");
  });
  it("prefers maxresdefault for YouTube thumbnails", () => {
    for (const name of ["default", "mqdefault", "hqdefault", "sddefault"]) {
      expect(highResArtworkUrl(`https://i.ytimg.com/vi/dQw4w9WgXcQ/${name}.jpg`)).toBe("https://i.ytimg.com/vi/dQw4w9WgXcQ/maxresdefault.jpg");
    }
  });
  it("upgrades Cover Art Archive sizes", () => {
    expect(highResArtworkUrl("https://coverartarchive.org/release-group/abc/front-250")).toBe("https://coverartarchive.org/release-group/abc/front-1200");
    expect(highResArtworkUrl("https://coverartarchive.org/release/abc/front-500")).toBe("https://coverartarchive.org/release/abc/front-1200");
  });
  it("leaves unknown URLs alone", () => {
    expect(highResArtworkUrl("https://example.com/cover.jpg")).toBe("https://example.com/cover.jpg");
  });
});

describe("highResArtworkSources", () => {
  it("lists high resolution first with originals as fallbacks, skipping empties and duplicates", () => {
    expect(highResArtworkSources([null, "https://i.scdn.co/image/ab67616d00001e02aa", "https://x.test/a.jpg", "https://x.test/a.jpg"]))
      .toEqual(["https://i.scdn.co/image/ab67616d0000b273aa", "https://i.scdn.co/image/ab67616d00001e02aa", "https://x.test/a.jpg"]);
  });
  it("falls back from maxresdefault to hqdefault then the original for YouTube", () => {
    expect(highResArtworkSources(["https://i.ytimg.com/vi/id1/default.jpg"])).toEqual([
      "https://i.ytimg.com/vi/id1/maxresdefault.jpg", "https://i.ytimg.com/vi/id1/hqdefault.jpg", "https://i.ytimg.com/vi/id1/default.jpg"]);
    expect(highResArtworkSources(["https://i.ytimg.com/vi/id1/hqdefault.jpg"])).toEqual([
      "https://i.ytimg.com/vi/id1/maxresdefault.jpg", "https://i.ytimg.com/vi/id1/hqdefault.jpg"]);
  });
});
