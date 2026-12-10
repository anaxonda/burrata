// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import YoutubeEnrichment from "./YoutubeEnrichment.svelte";
import type { Track } from "./lib/types";
const apiCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/api", () => ({ call: apiCall }));
const track: Track = { id: "youtube:abc", provider: "youtube", providerId: "abc", sourceUrl: "https://www.youtube.com/watch?v=abc", title: "El vals", artist: "", favorite: false, provenance: {} };
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) { await unmount(instance); instance = undefined; } document.body.innerHTML = ""; apiCall.mockReset(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
const suggested = { trackId: "youtube:abc", state: "suggested", match: { source: "musicbrainz", artist: "Daniil Trifonov", album: "Album X" } };

it("shows a suggestion with Accept and Dismiss and calls the matching commands", async () => {
  apiCall.mockImplementation(async (command: string) => command === "list_enrichment_suggestions" ? { item: suggested } : { ...suggested, state: "applied", changes: [{ field: "artist", value: "x" }], match: suggested.match });
  const onChanged = vi.fn();
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track, onChanged } as never }); await settle();
  expect(document.body.textContent).toContain("Looks like Daniil Trifonov · Album X");
  const [accept, dismiss] = [...document.querySelectorAll("button")];
  expect(accept.textContent).toBe("Accept"); expect(dismiss.textContent).toBe("Dismiss");
  accept.click(); await settle();
  expect(apiCall).toHaveBeenCalledWith("accept_enrichment_suggestion", { trackId: "youtube:abc" });
  expect(onChanged).toHaveBeenCalled();
  expect(document.body.textContent).toContain("Filled artist from MusicBrainz");
  expect(document.querySelector("button")?.textContent).toBe("Undo");
});

it("offers Undo for auto-applied enrichment and nothing for non-YouTube or complete tracks", async () => {
  apiCall.mockImplementation(async (command: string) => command === "list_enrichment_suggestions" ? { item: { ...suggested, state: "applied", changes: [{ field: "album", value: "A" }] } } : { ...suggested, state: "undone" });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: { ...track, artist: "A" } } as never }); await settle();
  document.querySelector("button")!.click(); await settle();
  expect(apiCall).toHaveBeenCalledWith("undo_enrichment", { trackId: "youtube:abc" });
  await unmount(instance); document.body.innerHTML = ""; apiCall.mockClear();
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: { ...track, provider: "local" } } as never }); await settle();
  expect(apiCall).not.toHaveBeenCalled();
  expect(document.body.textContent).toBe("");
});

it("offers a manual lookup when nothing is known yet", async () => {
  apiCall.mockImplementation(async (command: string) => command === "list_enrichment_suggestions" ? { item: null } : { ...suggested, outcome: "noMatch", state: "nomatch" });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track } as never }); await settle();
  document.querySelector("button")!.click(); await settle();
  expect(apiCall).toHaveBeenCalledWith("enrich_youtube_track", { trackId: "youtube:abc" });
  expect(document.body.textContent).toContain("No confident match found.");
});
