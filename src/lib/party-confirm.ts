/** The host's questions before ending a party or blocking a guest. */
import { confirmDialog } from "./confirm.svelte";

export const confirmEndParty = (name?: string | null): Promise<boolean> =>
  confirmDialog("All guests leave and the party link stops working. The songs are saved as a playlist.", {
    title: name ? `End “${name}”?` : "End the party?", confirmLabel: "End party", danger: true,
  });

export const confirmBlockGuest = (name: string): Promise<boolean> =>
  confirmDialog("They leave the party at once and can’t rejoin from the same browser. Their queued songs are removed.", {
    title: `Block ${name}?`, confirmLabel: "Block", danger: true,
  });
