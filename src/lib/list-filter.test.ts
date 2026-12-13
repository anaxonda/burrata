import { describe, expect, it } from "vitest";
import { matchesListFilter } from "./list-filter";

describe("matchesListFilter", () => {
  it("matches everything for an empty query", () => expect(matchesListFilter("  ", "Anything")).toBe(true));
  it("requires every word to appear in some field, ignoring case and accents", () => {
    expect(matchesListFilter("jazz fm", "Café JAZZ", "Paris FM")).toBe(true);
    expect(matchesListFilter("jazz rock", "Jazz FM", null)).toBe(false);
  });
});
