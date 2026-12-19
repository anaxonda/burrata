import { describe, expect, it } from "vitest";
import { formatKey, parseKey } from "./key-display";

describe("key display", () => {
  it("maps pitch class + mode to Camelot", () => {
    expect(formatKey("C")).toBe("8B");
    expect(formatKey("Am")).toBe("8A");
    expect(formatKey("G")).toBe("9B");
    expect(formatKey("Em")).toBe("9A");
    expect(formatKey("B")).toBe("1B");
    expect(formatKey("Dbm")).toBe("12A");
    expect(formatKey("F#m")).toBe("11A");
  });
  it("maps to Open Key and classic notation", () => {
    expect(formatKey("C", "openkey")).toBe("1d");
    expect(formatKey("Am", "openkey")).toBe("1m");
    expect(formatKey("G", "openkey")).toBe("2d");
    expect(formatKey("Bbm", "classic")).toBe("Bbm");
    expect(formatKey("A#m", "classic")).toBe("Bbm");
  });
  it("leaves unknown text unchanged", () => {
    expect(formatKey("nonsense")).toBe("nonsense");
    expect(parseKey("")).toBeNull();
  });
});
