// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import type { ArtistReleaseRef } from "./lib/artist-types";

vi.mock("svelte", async () => await import(
  // @ts-expect-error Match the browser runtime used by the direct import above.
 "../node_modules/svelte/src/index-client.js"));
import OtherEditions from "./OtherEditions.svelte";

const GROUP = "11111111-1111-4111-8111-111111111111";
const ed = (id: string, extra: Partial<ArtistReleaseRef> = {}): ArtistReleaseRef => ({
  release: { provider: "musicbrainz", id }, title: "Album", sourceUrl: `https://musicbrainz.org/release/${id}`, tracks: [], releaseGroupId: GROUP,
  credits: [{ name: "A", role: "artist", artist: { provider: "musicbrainz", id: "artist" }, sourceUrl: "" }], ...extra,
});
let stop: (() => void) | undefined;
afterEach(() => { stop?.(); document.body.innerHTML = ""; });
const settle = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); await tick(); };
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(OtherEditions, { target, props: props as never }); stop = () => unmount(instance); return target;
}

it("lists the other editions (year · format · source) and opens the chosen one", async () => {
  const get = vi.fn(async (..._args: unknown[]) => ({ artist: { provider: "musicbrainz" as const, id: "artist" }, items: [ed("cur"), ed("b", { year: 2011, format: "Digital Media", label: "Indie" }), ed("a", { releaseDate: "2001-02-03", format: "CD", country: "GB" })], sourceCoverage: [], warnings: [] }));
  const onOpen = vi.fn();
  const target = render({ release: ed("cur"), getReleaseEditions: get, onOpen });
  const toggle = target.querySelector<HTMLButtonElement>(".other-editions-toggle")!;
  expect(toggle.textContent).toBe("Other editions");
  expect(get).not.toHaveBeenCalled();
  toggle.click(); await settle();
  expect((get.mock.calls[0]![0] as ArtistReleaseRef).sourceUrl).toBe(`https://musicbrainz.org/release-group/${GROUP}`);
  expect(toggle.textContent).toBe("Other editions (2)");
  const rows = [...target.querySelectorAll<HTMLButtonElement>("li button")];
  expect(rows.map(row => row.textContent)).toEqual(["2001 · CD · GB", "2011 · Digital Media · Indie"]);
  rows[0]!.click();
  expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ release: { provider: "musicbrainz", id: "a" } }));
});

it("renders nothing for an album without MusicBrainz group identity", () => {
  const target = render({ release: ed("cur", { releaseGroupId: null }), getReleaseEditions: vi.fn(), onOpen: vi.fn() });
  expect(target.querySelector(".other-editions")).toBeNull();
});
