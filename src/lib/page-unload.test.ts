import { describe, expect, it } from "vitest";
import { pageUnloadBlockers, type PageUse } from "./page-unload";

const idle: PageUse = {
  nativePlayback: true,
  recordingLoaded: false,
  autoplayRadio: false,
  radioStation: false,
  trackDetection: false,
  otherTabs: false,
  dialogOpen: false,
  unsavedText: false,
  pageWork: false,
};

describe("dropping the page of a closed window", () => {
  it("may happen while a recording plays natively", () => {
    expect(pageUnloadBlockers(idle)).toEqual([]);
    expect(pageUnloadBlockers({ ...idle, recordingLoaded: true })).toEqual([]);
    // Without a recording there is no queue to extend.
    expect(pageUnloadBlockers({ ...idle, autoplayRadio: true })).toEqual([]);
  });

  it.each<[string, Partial<PageUse>]>([
    ["the page plays the sound", { nativePlayback: false }],
    ["autoplay radio after the queue", { autoplayRadio: true, recordingLoaded: true }],
    ["a radio station is loaded", { radioStation: true }],
    ["track detection is on", { trackDetection: true }],
    ["other tabs are open", { otherTabs: true }],
    ["a dialog is open", { dialogOpen: true }],
    ["unsaved text", { unsavedText: true }],
    ["the page has work running", { pageWork: true }],
  ])("stays: %s", (why, change) => {
    expect(pageUnloadBlockers({ ...idle, ...change })).toEqual([why]);
  });
});
