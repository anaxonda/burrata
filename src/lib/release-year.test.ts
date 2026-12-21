import { describe, expect, it } from "vitest";
import { releaseYear } from "./release-year";

describe("releaseYear", () => {
  it.each([
    ["21 Oct 2022 00:00:00 GMT", "2022"],
    ["27 May 2016 00:00:00 GMT", "2016"],
    ["October 21, 2022", "2022"],
    ["2022-10-21", "2022"],
    ["2022-10-21T05:00:00Z", "2022"],
    ["20221021", "2022"],
    ["1998", "1998"],
  ])("reads %s", (value, year) => expect(releaseYear(value)).toBe(year));

  it.each([null, undefined, "", "soon", "21 Oct", "0000-00-00"])("shows nothing for %s", (value) =>
    expect(releaseYear(value)).toBe(""));
});
