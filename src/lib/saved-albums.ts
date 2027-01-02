import type { LibraryEntity } from "./library";

/** A release's album in the saved library, by the reference the library itself answers to. */
export const albumRefId = (provider: string, releaseId: string) => `album:ref:${provider}:${releaseId}`;
type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;

export async function albumSaved(call: Call, id: string): Promise<boolean> {
  return (await call<LibraryEntity | null>("get_library_entity", { id }).catch(() => null))?.explicitlySaved ?? false;
}

/** The album leaves the saved library; its songs and files stay. */
export async function unsaveAlbum(call: Call, id: string): Promise<void> {
  await call("remove_library_entity_save", { id });
  window.dispatchEvent(new Event("library-changed"));
}
