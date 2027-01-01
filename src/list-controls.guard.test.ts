/**
 * Every list sorts and filters with the shared controls (ListHeader with a spec: SortMenu and FilterPanel). This fails
 * when a component brings its own select or button for that.
 */
import { parse } from "svelte/compiler";
import { expect, it } from "vitest";

const SHARED = ["ListHeader.svelte", "SortMenu.svelte", "FilterPanel.svelte", "ListFilter.svelte"];
const WORDS = /\b(sort|sorting|direction|ascending|descending|availability|filters?)\b/i;
/** `file: name` of each control that may stay, and why it is not a list's own sort or filter. */
const ALLOWED: Record<string, string> = {
  "App.svelte: Apply filters and reload Show earlier plays": "history paging button; the filters themselves are in the shared panel",
  "App.svelte: Close sort and filter": "scrim that closes the phone tools sheet, not a control of its own",
  "App.svelte: Clear filter": "empty-result action that resets the shared state",
  "App.svelte: Preparing sort… Loading… Load more tracks": "paging button whose busy text mentions sorting",
  "SearchPanel.svelte: Active search filters": "summary of the current search query and result filter",
  "SearchPanel.svelte: Remove filter: ×": "removes a term from that search summary",
  "SearchPanel.svelte: Reset filters": "clears the shared search options and result filter",
  "StationSearch.svelte: Station country filter Country": "term of the online station directory query, sent with its search form",
  "StationSearch.svelte: Station genre filter Genre": "term of the online station directory query, sent with its search form",
  "StationSearch.svelte: Station genre filter": "same online directory query term with a separate label and genre suggestions",
  "PlaybackQueuePanel.svelte: Sort upcoming tracks": "labelled wrapper around the shared SortMenu",
  "ArtistPage.svelte: Clear filters": "empty-result action that resets the shared state",
  "DirectoryBrowser.svelte: Hide filter and sort Filter and sort…": "phone menu row that shows the shared bar",
  "PartyPanel.svelte: Explicit tracks Filter · On Off": "a party setting (filter explicit tracks), not a list view",
  "PhoneSheet.svelte: Clear filters": "shared sheet footer used by ListHeader",
  "PlaybackQueuePanel.svelte: Queue actions and filters more": "⋯ button for the queue's phone actions sheet; sorting there is SortMenu",
  "PlaybackQueuePanel.svelte: Clear filter": "empty-result action that clears the shared filter field",
};

type Node = { type?: string; name?: string; data?: string; value?: unknown; raw?: string; [key: string]: unknown };
const children = (node: Node): Node[] => Object.entries(node).flatMap(([key, value]) =>
  key === "parent" || key === "metadata" || !value || typeof value !== "object" ? [] : (Array.isArray(value) ? value : [value]).filter((item): item is Node => Boolean(item) && typeof item === "object"));

/** Static words inside markup or an attribute expression: text and string literals, not identifiers. */
function words(node: Node): string {
  // Descendants contribute text, not CSS class names or SVG attributes.
  if (node.type === "RegularElement") return words(node.fragment as Node);
  if (node.type === "Text") return node.data ?? "";
  if (node.type === "Literal") return typeof node.value === "string" ? node.value : "";
  if (node.type === "TemplateElement") return (node.value as { raw: string }).raw;
  return children(node).map(words).join(" ");
}
const attributes = (element: Node) => ((element.attributes as Node[] | undefined) ?? []).filter(item => item.type === "Attribute" && ["aria-label", "title", "label"].includes(item.name!))
  .map(item => words(item));

const attribute = (element: Node, name: string) => words((((element.attributes as Node[] | undefined) ?? []).find(item => item.name === name) ?? { type: "Fragment" }) as Node).trim();

export function ownControls(source: string): string[] {
  const found: string[] = [];
  function visit(node: Node, label: string) {
    if (node.type === "RegularElement" && node.name === "label") label = words({ type: "Fragment", nodes: (node.fragment as { nodes: Node[] }).nodes.filter(child => child.type === "Text") });
    const group = node.type === "RegularElement" && attribute(node, "role").match(/^(radio)?group$/);
    const typed = node.type === "RegularElement" && node.name === "input" && /^(text|number|search|)$/.test(attribute(node, "type"));
    if (group || typed || (node.type === "RegularElement" && ["select", "button", "summary"].includes(node.name!))) {
      // A select or field is named by its label, not by its contents; a group by its attributes; a button also by its text.
      const own = node.name === "select" || node.name === "input" ? label : group ? "" : words(node.fragment as Node);
      const name = [...attributes(node), own].join(" ").replace(/\s+/g, " ").trim();
      if (WORDS.test(name)) found.push(name);
    }
    for (const child of children(node)) visit(child, label);
  }
  visit((parse(source, { modern: true }) as unknown as { fragment: Node }).fragment, "");
  return found;
}

it("finds a list's own sort, direction and filter controls", () => {
  expect(ownControls(`<label>Sort <select></select></label>`)).toHaveLength(1);
  expect(ownControls(`<button><span class="filters-badge">3</span></button>`)).toEqual([]);
  expect(ownControls(`<button><span>Sort</span></button>`)).toEqual(["Sort"]);
  expect(ownControls(`<select aria-label={\`\${x} sort direction\`}></select>`)).toHaveLength(1);
  expect(ownControls(`<button onclick={() => a > 1}>{up ? "Ascending" : "Descending"}</button>`)).toHaveLength(1);
  expect(ownControls(`<details><summary aria-label="Search filters">⌕</summary></details>`)).toHaveLength(1);
  expect(ownControls(`<label>Year<input aria-label="Filter albums by year" /></label>`)).toHaveLength(1);
  expect(ownControls(`<div role="group" aria-label="Filter by form"><button>Sonata</button></div>`)).toHaveLength(1);
  expect(ownControls(`<input type="checkbox" aria-label="Filter explicit" /><div role="group" aria-label="Playback"></div>`)).toEqual([]);
  expect(ownControls(`<button onclick={sortRows}>Play</button><select aria-label="Playlist"><option>Sort me</option></select>`)).toEqual([]);
});

it("keeps sort and filter controls in the shared list components", { timeout: 60_000 }, () => {
  const files = import.meta.glob("./*.svelte", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
  expect(Object.keys(files).length).toBeGreaterThan(50);
  const found = Object.entries(files).map(([path, source]) => [path.slice(2), source] as const).filter(([file]) => !SHARED.includes(file))
    .flatMap(([file, source]) => ownControls(source).map(name => `${file}: ${name}`));
  expect(found.filter(entry => !ALLOWED[entry]), "Use ListHeader with a spec (lib/list-filters.ts), or add the control to ALLOWED with its reason").toEqual([]);
  expect(Object.keys(ALLOWED).filter(entry => !found.includes(entry)), "Remove allow-list entries that no longer exist").toEqual([]);
});
