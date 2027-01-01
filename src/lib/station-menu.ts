import type { ActionHandlers } from "./track-actions";

/** What one station menu can do. The same builder serves the station page, cards, lists and the sidebar. */
export type StationActions = {
  play?: () => void;
  /** Go to the station page; left out there. */
  open?: () => void;
  identify?: () => void; identifying?: boolean;
  queue?: () => void;
  /** A guest's own saved stations. */
  saved?: boolean; toggleSaved?: () => void;
  source?: () => void;
  editUrl?: () => void; editingUrl?: boolean;
  rename?: () => void;
  remove?: () => void;
};

export function stationHandlers(name: string, actions: StationActions): ActionHandlers {
  const { play, open, identify, queue, toggleSaved, source, editUrl, rename, remove } = actions;
  return {
    play, open, queue, source, rename,
    identify: identify ? { run: identify, disabled: actions.identifying } : undefined,
    favorite: toggleSaved ? { run: toggleSaved, label: actions.saved ? "Remove from saved stations" : "Save station", icon: actions.saved ? "check" : "plus", pressed: actions.saved } : undefined,
    editUrl: editUrl ? { run: editUrl, label: actions.editingUrl ? "Cancel URL edit" : "Edit stream URL" } : undefined,
    remove: remove ? { run: remove, ariaLabel: `Remove ${name}` } : undefined,
  };
}
