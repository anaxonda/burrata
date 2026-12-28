/** The host's questions before ending a party or blocking a guest. */
import { confirmDialog } from "./confirm.svelte";

/** Null: the party goes on. Otherwise whether its songs become a playlist. */
export async function confirmEndParty(name?: string | null): Promise<{ savePlaylist: boolean } | null> {
  let savePlaylist = true;
  const end = await confirmDialog("All guests leave and the party link stops working.", {
    title: name ? `End “${name}”?` : "End the party?", confirmLabel: "End party", danger: true,
    check: { label: "Save the songs as a playlist", checked: true, set: checked => { savePlaylist = checked; } },
  });
  return end ? { savePlaylist } : null;
}

export const confirmBlockGuest = (name: string): Promise<boolean> =>
  confirmDialog("They leave the party at once and can’t rejoin from the same browser. Their queued songs are removed.", {
    title: `Block ${name}?`, confirmLabel: "Block", danger: true,
  });
