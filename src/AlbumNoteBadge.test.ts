import { describe, expect, it } from "vitest";
import { albumNoteBadge } from "./lib/notes";

describe("album note badge", () => {
  it("shows nothing without notes", () => {
    expect(albumNoteBadge(undefined)).toBeNull();
    expect(albumNoteBadge({ note: false, trackNotes: 0 })).toBeNull();
  });
  it("combines the album note and track note count", () => {
    expect(albumNoteBadge({ note: true, trackNotes: 0 })).toBe("Note");
    expect(albumNoteBadge({ note: true, trackNotes: 3 })).toBe("Note · 3 track notes");
    expect(albumNoteBadge({ note: true, trackNotes: 1 })).toBe("Note · 1 track note");
    expect(albumNoteBadge({ note: false, trackNotes: 2 })).toBe("2 track notes");
  });
});
