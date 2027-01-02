import { expect, it } from "vitest";
import { countryCodes, countryFilter } from "./country-filter";

it("offers countries with counts, most artists first and Unknown last, and keeps a chosen one listed", () => {
  const filter = countryFilter([{ code: "", count: 40 }, { code: "CL", count: 3 }, { code: "SE", count: 9 }], ["AR"]);
  expect(filter.choices.map(choice => choice.label)).toEqual(["Sweden (9)", "Chile (3)", "Argentina (0)", "Unknown (40)"]);
  expect(countryCodes(["CL", "unknown"])).toEqual(["CL", ""]);
});
