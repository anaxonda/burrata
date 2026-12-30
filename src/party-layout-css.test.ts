// @ts-expect-error Node types are not part of the app config.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const layer: string = readFileSync("src/PartyLayer.svelte", "utf8");
const page: string = readFileSync("src/page-scroll.css", "utf8");
const guest: string = readFileSync("src/App.svelte", "utf8");

it("keeps Now Playing's own layers (z-index 55) below the party screen's header, menu, Join and Up next", () => {
  expect(layer).toMatch(/\n {2}\.pl-now \{ z-index: 0;/);
  expect(layer).toMatch(/\n {2}\.pl-top \{ z-index: 1;/);
});

it("leaves Cancel and Save of Party permissions at the bottom of their sheet, not above the tab bar", () => {
  expect(page).not.toContain(".party-panel");
});

it("keeps the party header to one row and truncates long names", () => {
  const guest: string = readFileSync("src/PartySpeaker.svelte", "utf8");
  expect(guest).toMatch(/\.party-session \{[^}]*height: 44px/);
  const css = guest.match(/\.party-session strong \{([^}]*)\}/)?.[1];
  for (const part of ["min-width: 0", "overflow: hidden", "text-overflow: ellipsis", "white-space: nowrap"]) expect(css).toContain(part);
});

it("sizes the portrait queue row to its header, optional votes and expanded list", () => {
  expect(layer).toContain("class:withSheet={standalone && sheet && queue.length > 0}");
  expect(layer).toMatch(/\.pl\.withSheet \{[^}]*grid-template-rows: minmax\(0, 1fr\) auto/);
  expect(layer).toMatch(/\.pl\.withSheet \.pl-now \{[^}]*grid-row: 1 \/ 2; bottom: 8px/);
  expect(layer).toContain(".pl.withSheet:has(.pl-next.open) .pl-now :global(.artwork-stage) { min-height: 0; }");
  expect(layer).toMatch(/\.pl\.withSheet \.pl-next\.sheet \{[^}]*position: relative; grid-row: 2/);
});

it("leaves room for majority and the number spinner in Votes needed", () => {
  expect(readFileSync("src/PartyPanel.svelte", "utf8")).toMatch(/input\[placeholder="majority"\] \{ width: 7rem;/);
});

it("centres the party play button without adding a spacer to the mini player", () => {
  const phone: string = readFileSync("src/phone-layout.css", "utf8");
  expect(phone).toMatch(/\.phone\.phone-np [^{]*\.party-transport:has\(\.play-button \+ \.party-vote\)::before \{[^}]*width: 44px/);
  expect(phone).toMatch(/playback-queue-panel > \.list-header \{ padding-inline: 18px 10px/);
  expect(readFileSync("src/PlaybackQueuePanel.svelte", "utf8")).toMatch(/\.party-remove \{ order: 3;/);
  expect(guest).toMatch(/\.party-ended \{ display: grid; gap: 1rem;/);
});
