import { describe, expect, it } from "vitest";
import { compareArtistNames, compareRecordingTitles } from "./matching-text";

describe("catalog text comparison", () => {
  it("reports canonical and Latin accent evidence separately", () => {
    expect(compareArtistNames(" RITA   PAYE\u0301S ", "Rita Payés")).toBe("canonical");
    expect(compareArtistNames("Rita Payés", "Rita Payes")).toBe("accent-folded");
    expect(compareArtistNames("I", "i")).toBe("canonical");
    expect(compareArtistNames("ı", "i")).toBe("conflict");
    expect(compareArtistNames(null, "Rita Payés")).toBe("unknown");
  });

  it("preserves meaningful non-Latin marks, symbols and title punctuation", () => {
    expect(compareArtistNames("が", "か\u3099")).toBe("canonical");
    expect(compareArtistNames("が", "か")).toBe("conflict");
    expect(compareArtistNames("AC/DC", "ACDC")).toBe("conflict");
    expect(compareRecordingTitles("$ome $exy $ongs 4 U", "Some Sexy Songs 4 U")).toBe("conflict");
    expect(compareRecordingTitles("II. Andante", "III. Andante")).toBe("conflict");
  });
});
