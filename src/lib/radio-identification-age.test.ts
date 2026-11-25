import { expect, it } from "vitest";
import { identifiedAgoLabel, showLastIdentification } from "./radio-identification-age";

const now = Date.parse("2026-11-24T12:00:00Z");
it("labels and limits past radio identifications by age", () => {
  expect(identifiedAgoLabel("2026-11-24T11:59:40Z", now)).toBe("Identified just now");
  expect(identifiedAgoLabel("2026-11-24T11:48:00Z", now)).toBe("Identified 12 min ago");
  expect(identifiedAgoLabel("2026-11-24T09:00:00Z", now)).toBe("Identified 3 h ago");
  expect(identifiedAgoLabel(undefined, now)).toBe("");
  expect(showLastIdentification("2026-11-24T09:00:00Z", now, false)).toBe(true);
  expect(showLastIdentification("2026-11-23T09:00:00Z", now, true)).toBe(false);
  expect(showLastIdentification(null, now, true)).toBe(true);
  expect(showLastIdentification(null, now, false)).toBe(false);
});
