import { describe, expect, it } from "vitest";
import { noteTargetArgs } from "./note-editor";
import { activeMarkers, defaultNoteLevel, MARKER_GLYPH, noteLevelChoices, noteLevelOf, noteSummary, parseInline, parseNoteMarkdown, safeNoteLink } from "./notes";

describe("note markdown", () => {
  it("renders bold, italic and links as structure, never as HTML", () => {
    expect(parseInline("a **b** *c* [d](https://x.test/p?q=1)")).toEqual([
      { kind: "text", text: "a " },
      { kind: "bold", children: [{ kind: "text", text: "b" }] },
      { kind: "text", text: " " },
      { kind: "italic", children: [{ kind: "text", text: "c" }] },
      { kind: "text", text: " " },
      { kind: "link", href: "https://x.test/p?q=1", text: "d" },
    ]);
  });
  it("keeps markup characters in tags and images as plain text", () => {
    const blocks = parseNoteMarkdown("<script>alert(1)</script> ![x](https://e.test/i.png) <img src=x onerror=y>");
    expect(blocks).toHaveLength(1);
    const kinds = JSON.stringify(blocks);
    expect(kinds).toContain("<script>alert(1)</script>");
    expect(blocks[0]!.kind === "paragraph" && blocks[0]!.children.every(part => part.kind === "text" || part.kind === "link")).toBe(true);
  });
  it("accepts only http, https and mailto links", () => {
    expect(safeNoteLink("https://a.test")).toBe("https://a.test");
    expect(safeNoteLink("mailto:a@b.test")).toBe("mailto:a@b.test");
    for (const bad of ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "//a.test", "ftp://a.test", " javascript:x"]) expect(safeNoteLink(bad)).toBeNull();
    expect(parseInline("[x](javascript:alert(1))")).toEqual([{ kind: "text", text: "[x](javascript:alert(1))" }]);
  });
  it("auto-links bare URLs without swallowing trailing punctuation", () => {
    expect(parseInline("see https://a.test/x.")).toEqual([
      { kind: "text", text: "see " },
      { kind: "link", href: "https://a.test/x", text: "https://a.test/x" },
      { kind: "text", text: "." },
    ]);
  });
  it("parses bullet and numbered lists and paragraphs", () => {
    const blocks = parseNoteMarkdown("intro\n\n- one\n- **two**\n\n1. a\n2. b");
    expect(blocks.map(block => block.kind)).toEqual(["paragraph", "list", "list"]);
    const [, bullets, numbers] = blocks;
    expect(bullets).toMatchObject({ ordered: false });
    expect(numbers).toMatchObject({ ordered: true });
    expect(bullets!.kind === "list" && bullets!.items).toHaveLength(2);
  });
  it("does not treat snake_case or math as emphasis", () => {
    expect(parseInline("my_file_name and 2*3*4")).toEqual([
      { kind: "text", text: "my_file_name and 2" },
      { kind: "italic", children: [{ kind: "text", text: "3" }] },
      { kind: "text", text: "4" },
    ]);
  });
  it("summarises without syntax", () => {
    expect(noteSummary("- **Great** [live](https://a.test) cut")).toBe("Great live cut");
    expect(noteSummary("x".repeat(300), 20)).toHaveLength(20);
  });
});

describe("markers and level picker", () => {
  it("lists active markers entry first", () => {
    expect(activeMarkers({ entry: true, track: true, album: false, artist: true })).toEqual(["entry", "track", "artist"]);
    expect(activeMarkers(undefined)).toEqual([]);
  });
  it("puts the version-only marker between the entry and the track marker", () => {
    expect(activeMarkers({ entry: true, version: true, track: true, album: false, artist: false })).toEqual(["entry", "version", "track"]);
    expect(MARKER_GLYPH.version).not.toBe(MARKER_GLYPH.track);
  });
  it("offers a version-only level for tracks and maps stored notes back to it", () => {
    const kinds = noteLevelChoices({ inPlaylist: false, hasAlbum: true, hasArtist: true, hasVersion: true }).map(choice => choice.kind);
    expect(kinds).toEqual(["track", "version", "album", "artist"]);
    expect(noteLevelOf({ targetKind: "track", targetKey: "version:youtube:abc" })).toBe("version");
    expect(noteLevelOf({ targetKind: "track", targetKey: "rec-1" })).toBe("track");
    expect(noteTargetArgs({ track: { id: "t1" } as never }, "version")).toEqual({ kind: "track", trackId: "t1", versionOnly: true });
    expect(noteTargetArgs({ track: { id: "t1" } as never }, "track")).toEqual({ kind: "track", trackId: "t1" });
  });
  it("defaults to the playlist entry inside a playlist and the track elsewhere", () => {
    expect(defaultNoteLevel({ inPlaylist: true })).toBe("playlist_entry");
    expect(defaultNoteLevel({ inPlaylist: false })).toBe("track");
  });
  it("offers levels most specific first and omits missing album or artist", () => {
    const inList = noteLevelChoices({ inPlaylist: true, hasAlbum: true, hasArtist: true });
    expect(inList.map(choice => choice.kind)).toEqual(["playlist_entry", "track", "album", "artist"]);
    expect(inList[0]!.label).toBe("Only in this playlist");
    expect(inList[1]!.label).toBe("About this track (everywhere)");
    expect(noteLevelChoices({ inPlaylist: false, hasAlbum: false, hasArtist: true }).map(choice => choice.kind)).toEqual(["track", "artist"]);
  });
});
