// When the page of a closed window can be dropped to free its memory, and what
// has to keep it.

export interface PageUse {
  /** False when the page itself makes the sound. */
  nativePlayback: boolean;
  /** A recording is loaded, playing or paused. */
  recordingLoaded: boolean;
  /** The page is what adds radio recordings when the queue ends. */
  autoplayRadio: boolean;
  /** The page marks and identifies what a station plays. */
  radioStation: boolean;
  /** The page listens for the tracks inside a long recording. */
  trackDetection: boolean;
  /** Tabs other than the shown one live only in the page. */
  otherTabs: boolean;
  dialogOpen: boolean;
  unsavedText: boolean;
  /** Work the page drives: an import, an upload, a restore, a pending reply to a command. */
  pageWork: boolean;
}

/** Why the page has to stay; empty when it may be dropped. */
export function pageUnloadBlockers(use: PageUse): string[] {
  const blockers: [boolean, string][] = [
    [!use.nativePlayback, "the page plays the sound"],
    [use.autoplayRadio && use.recordingLoaded, "autoplay radio after the queue"],
    [use.radioStation, "a radio station is loaded"],
    [use.trackDetection, "track detection is on"],
    [use.otherTabs, "other tabs are open"],
    [use.dialogOpen, "a dialog is open"],
    [use.unsavedText, "unsaved text"],
    [use.pageWork, "the page has work running"],
  ];
  return blockers.filter(([blocks]) => blocks).map(([, why]) => why);
}
