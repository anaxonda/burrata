// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { sectionKey, startupSection } from "./phone-navigation";

describe("startupSection", () => {
  beforeEach(() => localStorage.clear());
  it("keeps a saved Library section", () => {
    localStorage.setItem(sectionKey, "history");
    expect(startupSection()).toBe("history");
  });
  it("does not restore the legacy downloaded section, which now opens Download activity", () => {
    localStorage.setItem(sectionKey, "downloaded");
    expect(startupSection()).toBe("playlists");
  });
});
