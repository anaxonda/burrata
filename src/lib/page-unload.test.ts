import { describe, expect, it } from "vitest";
import { PAGE_UNLOAD_AFTER_MS, pageUnloadBlockers, type PageUse } from "./page-unload";

const idle: PageUse = {
  hiddenForMs: PAGE_UNLOAD_AFTER_MS,
  nativePlayback: true,
  recordingLoaded: false,
  autoplayRadio: false,
  radioStation: false,
  dialogOpen: false,
  unsavedText: false,
  pageWork: false,
};

describe("unloading the page of a hidden window", () => {
  it("may happen after two hidden minutes, also while a recording plays natively", () => {
    expect(pageUnloadBlockers(idle)).toEqual([]);
    expect(pageUnloadBlockers({ ...idle, recordingLoaded: true })).toEqual([]);
    // Without a recording there is no queue to extend.
    expect(pageUnloadBlockers({ ...idle, autoplayRadio: true })).toEqual([]);
  });

  it.each<[string, Partial<PageUse>]>([
    ["not hidden long enough", { hiddenForMs: null }],
    ["not hidden long enough", { hiddenForMs: PAGE_UNLOAD_AFTER_MS - 1 }],
    ["the page plays the sound", { nativePlayback: false }],
    ["autoplay radio after the queue", { autoplayRadio: true, recordingLoaded: true }],
    ["a radio station is loaded", { radioStation: true }],
    ["a dialog is open", { dialogOpen: true }],
    ["unsaved text", { unsavedText: true }],
    ["the page has work running", { pageWork: true }],
  ])("stays: %s", (why, change) => {
    expect(pageUnloadBlockers({ ...idle, ...change })).toEqual([why]);
  });
});
