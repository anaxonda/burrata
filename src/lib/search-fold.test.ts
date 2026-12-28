import { describe, expect, it } from "vitest";
import examples from "../../crates/burrata-core/fixtures/search-fold.json";
import { searchFold } from "./search-fold";
import { filterTracks } from "./track-sort";

describe("searchFold", () => {
  it("folds accents, case and special letters", () => {
    expect(searchFold("ROSALÍA")).toBe("rosalia");
    expect(searchFold("Beyoncé")).toBe("beyonce");
    expect(searchFold("Straße Æon Œuvre")).toBe("strasse aeon oeuvre");
    expect(searchFold("Łódź Đorđe Þór Møller")).toBe("lodz dorde thor moller");
    expect(searchFold("ｆｕｌｌ ﬁnal İstanbul")).toBe("full final istanbul");
  });
  it("agrees with burrata-core on the shared examples", () => {
    for (const [left, right] of examples.same) expect(searchFold(left!), left).toBe(searchFold(right!));
    for (const [left, right] of examples.different) expect(searchFold(left!), left).not.toBe(searchFold(right!));
  });
  it("keeps other scripts distinct", () => {
    expect(searchFold("Й Привет")).toBe("й привет");
    expect(searchFold("が")).not.toBe(searchFold("か"));
    expect(searchFold("東京 한글")).toBe("東京 한글");
  });
  it("lets an unaccented query find an accented track", () => {
    const tracks = [{ id: "1", title: "Malamente", artist: "ROSALÍA" }, { id: "2", title: "x", artist: "Other" }] as never[];
    for (const query of ["rosalia", "Rosalia", "ROSALIA", "Rosalía"]) {
      expect(filterTracks(tracks, { query })).toHaveLength(1);
    }
  });
});
