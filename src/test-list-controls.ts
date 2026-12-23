/** Test helpers for the shared list controls (SortMenu, FilterPanel, the Search ⋯ menu). Used by *.test.ts only. */
import { tick } from "svelte";

export const sortRow = (root: ParentNode, field: string) => root.querySelector<HTMLButtonElement>(`[data-sort="${field}"]`);
export async function chooseSort(root: ParentNode, field: string) {
  const row = sortRow(root, field)!;
  if (row.getAttribute("aria-checked") !== "true") row.click();
  await tick();
}
const directionButtons = (root: ParentNode) => [...root.querySelectorAll<HTMLButtonElement>('[aria-label="Sort direction"] button')];
export async function setDirection(root: ParentNode, direction: "asc" | "desc") {
  directionButtons(root)[direction === "asc" ? 0 : 1]!.click();
  await tick();
}
export const direction = (root: ParentNode) => directionButtons(root)[1]?.getAttribute("aria-pressed") === "true" ? "desc" : "asc";
export const durationInput = (root: ParentNode, bound: "Minimum" | "Maximum") => root.querySelector<HTMLInputElement>(`[aria-label="${bound} duration"]`);
export async function typeInto(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
}
export const typeDuration = (root: ParentNode, bound: "Minimum" | "Maximum", value: string) => typeInto(durationInput(root, bound)!, value);
/** A chip in the filter panel (or the source chips), by its exact text. */
export const chip = (root: ParentNode, text: string) => [...root.querySelectorAll<HTMLButtonElement>(".fp-chip, .source-chip")].find(button => button.textContent?.trim() === text);

export async function openMore(root: ParentNode) {
  if (!root.querySelector(".search-more-menu")) root.querySelector<HTMLButtonElement>(".search-more")!.click();
  await tick();
}
export async function moreAction(root: ParentNode, label: string) {
  await openMore(root);
  return [...root.querySelectorAll<HTMLButtonElement>(".search-more-menu button")].find(button => button.textContent?.trim() === label) ?? null;
}
export async function moreSwitch(root: ParentNode, name: string) {
  await openMore(root);
  return root.querySelector<HTMLInputElement>(`[aria-label="${name}"]`);
}
