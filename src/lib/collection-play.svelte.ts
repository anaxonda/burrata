/** The collection page whose compact Play row has scrolled out of view. The top bar shows a small
 * play button for it. Only one collection page is open at a time; the owner token keeps a page that is
 * closing from clearing the entry of the page that replaced it. */
export type CollectionPlayEntry = { owner: symbol; label: string; disabled: boolean; play: () => void };
export const collectionPlay = $state<{ current: CollectionPlayEntry | null }>({ current: null });
