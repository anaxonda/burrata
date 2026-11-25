// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte internal client runtime lacks public declarations
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ClassicalWorks from "./ClassicalWorks.svelte";
import { classicalWorkPlacement } from "./lib/classical-works";
import type { Track } from "./lib/types";

const tracks: Track[] = [1, 2].map(part => ({
  id: `local:${part}`, provider: "local", providerId: String(part), sourceUrl: `local:${part}`, artist: "Pianist",
  title: `Movement ${part}`, album: "Piano sonatas", localPath: `/music/sonatas/${part}.flac`, trackNumber: part, favorite: false,
  provenance: {
    source: "local file tags",
    embeddedClassical: { version: 1, work: "Sonata, Op. 2", movement: `Movement ${part}`, movementNumber: part, movementTotal: 2, composers: ["Beethoven"] },
  },
}));
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => {
  if (instance) await unmount(instance);
  instance = undefined;
  document.body.innerHTML = "";
});

async function render(workKey: string | null, query = "", rows: Track[] = tracks) {
  const call = vi.fn(async () => ({ tracks: [...rows].reverse(), total: rows.length }));
  const onOpen = vi.fn(), onQuery = vi.fn(), onPlay = vi.fn();
  const target = document.createElement("div"); document.body.append(target);
  instance = mount(ClassicalWorks, { target, props: { call, query, workKey, onOpen, onQuery, trackActions: { onPlay } } as never });
  await tick();
  await Promise.resolve();
  await tick();
  return { target, call, onOpen, onQuery, onPlay };
}

it("filters work results by composer and opens that stable work key", async () => {
  const { target, call, onOpen, onQuery } = await render(null, "Beethoven 2");
  expect(call).toHaveBeenCalledWith("list_tracks_page", { view: "works", limit: 200, offset: 0 });
  const input = target.querySelector<HTMLInputElement>('input[type="search"]')!;
  expect(input.value).toBe("Beethoven 2");
  input.value = "Sonata";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  expect(onQuery).toHaveBeenCalledWith("Sonata");
  target.querySelector<HTMLButtonElement>(".work-results button")!.click();
  expect(onOpen).toHaveBeenCalledWith(classicalWorkPlacement(tracks[0]!)?.key);
});

it("restores the saved album order and plays one movement or the entire tagged programme", async () => {
  const { target, onPlay } = await render(classicalWorkPlacement(tracks[0]!)!.key);
  target.querySelector<HTMLButtonElement>('[aria-label="Play work: Sonata, Op. 2"]')!.click();
  await tick();
  expect(onPlay).toHaveBeenCalledWith(tracks[0], tracks, 0);
  const rows = [...target.querySelectorAll<HTMLButtonElement>(".track-title")];
  rows[1]!.click();
  await tick();
  expect(onPlay).toHaveBeenLastCalledWith(tracks[1], [tracks[1]], 0);
});

const titled: Track[] = [
  ["Cello Suite No. 1 in G Major, BWV 1007: II. Allemande", "Johann Sebastian Bach, Yo-Yo Ma", "Suites", 2],
  ["Cello Suite No. 1 in G Major, BWV 1007: I. Prélude", "Johann Sebastian Bach, Yo-Yo Ma", "Suites", 1],
  ["Bach: Cello Suite No. 1 in G Major, BWV 1007: I. Prelude", "Mischa Maisky", "Maisky plays Bach", 1],
  ["Symphonie Nr.41 in C-dur KV 551 (Jupiter) - 4. Molto Allegro", "Wiener Philarmoniker - Leonard Bernstein", "Mozart 3D", 8],
].map(([title, artist, album, trackNumber]) => ({
  id: `subsonic:${title}`, provider: "subsonic", providerId: String(title), sourceUrl: "", title: String(title), artist: String(artist),
  album: String(album), trackNumber: Number(trackNumber), favorite: false, provenance: {},
}));

it("browses title-recognised works under composer headings with a from-titles badge", async () => {
  const { target, onOpen } = await render(null, "", titled);
  expect([...target.querySelectorAll(".composer-works h3")].map(node => node.textContent)).toEqual(["Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]);
  expect(target.querySelectorAll(".work-results .work-badge")).toHaveLength(2);
  const chips = [...target.querySelectorAll<HTMLButtonElement>(".composer-chips button")];
  expect(chips.map(chip => chip.textContent?.trim())).toEqual(["All composers", "Johann Sebastian Bach", "Wolfgang Amadeus Mozart"]);
  chips[2]!.click();
  await tick();
  expect([...target.querySelectorAll(".composer-works h3")].map(node => node.textContent)).toEqual(["Wolfgang Amadeus Mozart"]);
  target.querySelector<HTMLButtonElement>(".work-results button")!.click();
  expect(onOpen).toHaveBeenCalledWith("title:mozart|k 551");
});

it("shows performances of a work and plays one performance in movement order", async () => {
  const { target, onPlay } = await render("title:bach|bwv 1007", "", titled);
  expect(target.querySelector(".work-catalogue")?.textContent).toBe("BWV 1007");
  const cards = [...target.querySelectorAll(".performance-card")];
  expect(cards.map(card => card.querySelector("strong")?.textContent)).toEqual(["Mischa Maisky", "Yo-Yo Ma"]);
  expect(cards[1]?.textContent).toContain("2 movements");
  cards[1]!.querySelector<HTMLButtonElement>("button")!.click();
  await tick();
  expect(onPlay).toHaveBeenCalledWith(titled[1], [titled[1], titled[0]], 0);
});

it("explains how works are recognised when none are saved", async () => {
  const { target } = await render(null, "", []);
  expect(target.textContent).toContain("catalogue number");
  expect(target.textContent).toContain("MusicBrainz");
});
