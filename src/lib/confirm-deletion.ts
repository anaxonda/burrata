import { openModal } from "./modal-stack";
import { takeApproval } from "./undo-removal.svelte";
import type { DeletionConfirmation } from "./http-transport";

const questions: Record<string, string> = {
  delete_collection: "Delete this playlist?",
  delete_playlist: "Delete this playlist?",
  delete_track_bookmark: "Delete this bookmark?",
  delete_note: "Delete this note?",
  delete_track_file: "Delete this audio file?",
  remove_radio_station: "Remove this radio station?",
  remove_download_job: "Remove this download from the list?",
  remove_unavailable_downloads: "Remove unavailable downloads?",
  remove_missing_downloads: "Remove missing downloads?",
  remove_missing_track_file_record: "Remove this missing file from the library?",
  remove_directory_root: "Remove this folder from the folder browser?",
  remove_saf_library_folder: "Remove this folder from the library?",
  remove_managed_slskd_share: "Stop sharing this folder?",
  remove_dictionary: "Remove this dictionary?",
  remove_library_entity_save: "Remove this item from the library?",
  remove_unsorted_library_entries: "Remove these unsorted items from the library?",
  remove_playback_history_entry: "Remove this play from history?",
  cancel_download: "Cancel this download?",
  cancel_download_operation: "Cancel these downloads?",
  clear_playback_diagnostics: "Clear playback diagnostics?",
  clear_user_chosen_playback_source: "Forget the playback source you chose?",
  disconnect_jellyfin: "Disconnect Jellyfin?",
  disconnect_subsonic: "Disconnect Subsonic?",
};

/** The first line of text the server's preview offers, if it has one. */
function previewLine(preview: unknown): string {
  if (!preview || typeof preview !== "object") return "";
  const record = preview as Record<string, unknown>;
  for (const key of ["summary", "message", "description", "title", "name"]) {
    const value = record[key];
    if (typeof value === "string" && value.trim()) return value.trim().slice(0, 300);
  }
  return "";
}

/** A plain confirmation dialog for the second step of a remote deletion. Resolves true only on explicit confirmation. */
export function confirmDeletion(request: DeletionConfirmation, doc: Document = document): Promise<boolean> {
  // Already decided in the page, and it can still be undone there.
  if (takeApproval(request.tool, request.args)) return Promise.resolve(true);
  return new Promise(resolve => {
    const dialog = doc.createElement("dialog");
    dialog.className = "confirm-deletion";
    const removal = request.tool === "remove_playlist_entries" || request.tool === "remove_from_collection";
    const count = request.songCount;
    const songs = count == null ? "these songs" : count === 1 ? "1 song" : `${count} songs`;
    const playlist = request.playlistName ? `“${request.playlistName}”` : "this playlist";
    const question = request.undoGuestRemoval ? `Restore songs to ${playlist}?` : removal ? `Remove ${songs} from ${playlist}?` : questions[request.tool] ?? "Confirm this change?";
    dialog.setAttribute("aria-label", question);
    dialog.style.cssText = "max-width:min(420px,calc(100vw - 32px));padding:16px;border:1px solid var(--line,#454a50);border-radius:12px;background:var(--surface,#17191c);color:var(--text,#eef5f0)";
    const title = doc.createElement("h2");
    title.textContent = question;
    title.style.cssText = "margin:0 0 8px;font-size:1.05rem";
    const body = doc.createElement("p");
    body.textContent = removal ? "Your audio files will stay where they are." : "This changes the Burrata server you’re connected to.";
    const detail = previewLine(request.preview);
    const extra = doc.createElement("p");
    extra.textContent = detail;
    extra.style.cssText = "opacity:.8";
    const actions = doc.createElement("div");
    actions.style.cssText = "display:flex;gap:8px;justify-content:flex-end;margin-top:12px";
    const cancel = doc.createElement("button");
    cancel.type = "button";
    cancel.textContent = "Cancel";
    const confirm = doc.createElement("button");
    confirm.type = "button";
    confirm.textContent = request.undoGuestRemoval ? "Restore" : removal ? "Remove" : question.startsWith("Delete ") ? "Delete" : "Continue";
    confirm.className = "destructive";
    const finish = (value: boolean) => { dialog.close(); dialog.remove(); resolve(value); };
    cancel.onclick = () => finish(false);
    confirm.onclick = () => finish(true);
    dialog.addEventListener("cancel", event => { event.preventDefault(); finish(false); });
    actions.append(cancel, confirm);
    dialog.append(title, body);
    if (detail) dialog.append(extra);
    dialog.append(actions);
    doc.body.append(dialog);
    openModal(dialog);
    cancel.focus();
  });
}
