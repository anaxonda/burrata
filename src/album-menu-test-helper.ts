// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { tick } from "../node_modules/svelte/src/index-client.js";

/** Open the "More actions" menu of an album card (the first one under `root`) and return its dialog. */
export async function openAlbumMenu(root: ParentNode = document, index = 0): Promise<HTMLDialogElement> {
  root.querySelectorAll<HTMLButtonElement>(".release-more")[index]!.click();
  await tick();
  return document.querySelector<HTMLDialogElement>("dialog.album-menu")!;
}
export const menuButton = (menu: ParentNode, label: string | RegExp) =>
  [...menu.querySelectorAll<HTMLButtonElement>("button")].find(button => typeof label === "string" ? (button.getAttribute("aria-label") ?? button.textContent?.trim()) === label || button.textContent?.trim() === label : label.test(button.getAttribute("aria-label") ?? button.textContent ?? ""))!;
