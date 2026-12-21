/**
 * The one list of library sections. The desktop sidebar/tab strip, the phone tab bar, the phone Library home list
 * and the tab-bar settings all read ids, labels, icons and order from here, so a section has the same name and
 * glyph everywhere. Phones differ from desktop in layout only.
 */
export type SectionId =
  | "playlists" | "tracks" | "artists" | "albums" | "works" | "radio" | "history" | "downloaded" | "folders" | "bookmarks" | "notes";

export type NavSection = {
  id: SectionId;
  /** The one display name. */
  label: string;
  /** Text glyph for dense lists. */
  glyph: string;
  /** Sections the desktop Library tab strip shows as views of the library page. */
  libraryView?: boolean;
};

/** Order is the display order everywhere. Ids are stored in saved preferences: never rename an id, only its label. */
export const NAV_SECTIONS: readonly NavSection[] = [
  { id: "playlists", label: "Playlists", glyph: "☰", libraryView: true },
  { id: "tracks", label: "Tracks", glyph: "♫", libraryView: true },
  { id: "artists", label: "Artists", glyph: "♪", libraryView: true },
  { id: "albums", label: "Albums", glyph: "◫", libraryView: true },
  { id: "works", label: "Composers", glyph: "♬", libraryView: true },
  { id: "radio", label: "Radio", glyph: "◉" },
  { id: "history", label: "History", glyph: "◷" },
  { id: "downloaded", label: "Downloads", glyph: "⤓" },
  { id: "folders", label: "Folders", glyph: "▤" },
  { id: "bookmarks", label: "Bookmarks", glyph: "⚑", libraryView: true },
  { id: "notes", label: "Notes", glyph: "✎", libraryView: true },
];

export const SECTION_IDS: SectionId[] = NAV_SECTIONS.map(section => section.id);
export const sectionLabel = (id: SectionId): string => NAV_SECTIONS.find(section => section.id === id)!.label;
export const sectionGlyph = (id: SectionId): string => NAV_SECTIONS.find(section => section.id === id)!.glyph;
/** The sections the desktop Library tab strip lists: model order, except Playlists follows the catalogue views. */
export const LIBRARY_VIEW_SECTIONS: readonly NavSection[] = (() => {
  const views = NAV_SECTIONS.filter(section => section.libraryView && section.id !== "playlists");
  views.splice(views.findIndex(section => section.id === "works") + 1, 0, NAV_SECTIONS.find(section => section.id === "playlists")!);
  return views;
})();
