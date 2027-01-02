// When the page of a hidden window could be unloaded to free its memory. Only
// the rules: nothing hides or unloads the window yet.

/** How long the window must have been hidden. */
export const PAGE_UNLOAD_AFTER_MS = 120_000;

export interface PageUse {
  /** null while the window is on screen. */
  hiddenForMs: number | null;
  /** False when the page itself makes the sound. */
  nativePlayback: boolean;
  /** A recording is loaded, playing or paused. */
  recordingLoaded: boolean;
  /** The page is what adds radio recordings when the queue ends. */
  autoplayRadio: boolean;
  /** The page marks and identifies what a station plays. */
  radioStation: boolean;
  dialogOpen: boolean;
  unsavedText: boolean;
  /** Work the page drives: an import, an upload, a restore, a backup reading its settings, a pending reply to a command. */
  pageWork: boolean;
}

/** Why the page has to stay; empty when it may be unloaded. */
export function pageUnloadBlockers(use: PageUse): string[] {
  const blockers: [boolean, string][] = [
    [use.hiddenForMs === null || use.hiddenForMs < PAGE_UNLOAD_AFTER_MS, "not hidden long enough"],
    [!use.nativePlayback, "the page plays the sound"],
    [use.autoplayRadio && use.recordingLoaded, "autoplay radio after the queue"],
    [use.radioStation, "a radio station is loaded"],
    [use.dialogOpen, "a dialog is open"],
    [use.unsavedText, "unsaved text"],
    [use.pageWork, "the page has work running"],
  ];
  return blockers.filter(([blocks]) => blocks).map(([, why]) => why);
}
