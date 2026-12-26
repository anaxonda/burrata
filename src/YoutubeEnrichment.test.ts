// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import YoutubeEnrichment from "./YoutubeEnrichment.svelte";
import type { Track } from "./lib/types";
import { webDevice } from "./lib/web-device.svelte";
const apiCall = vi.hoisted(() => vi.fn());
vi.mock("./lib/api", () => ({ call: apiCall }));
const track: Track = { id: "youtube:abc", provider: "youtube", providerId: "abc", sourceUrl: "https://www.youtube.com/watch?v=abc", title: "El vals", artist: "", favorite: false, provenance: {} };
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { webDevice.active = null; webDevice.me = null; if (instance) { await unmount(instance); instance = undefined; } document.body.innerHTML = ""; apiCall.mockReset(); });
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

const upload: Track = { ...track, title: "Winter Song - Some Singer", artist: "uploader1969", durationSeconds: 181, provenance: { artistSource: "uploader", channelName: "uploader1969" } };
function asGuest(searchOnline = true) {
  webDevice.active = { player: {} as never, http: {} as never, guest: true };
  webDevice.me = { kind: "guest", permissions: { library: { mode: "none" }, searchOnline } as never };
}

it("shows a guest what the catalogs say and never asks the host to save it", async () => {
  asGuest();
  apiCall.mockResolvedValue({ resolved: true, found: true, basis: "catalog", artist: "Some Singer", title: "Winter Song", album: "Winter Album" });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: upload } as never }); await settle();
  expect(document.body.textContent).toContain("This video has no artist yet.");
  document.querySelector("button")!.click(); await settle();
  expect(apiCall.mock.calls).toEqual([["resolve_youtube_display_artist",
    { videoId: "abc", title: "Winter Song - Some Singer", channel: "uploader1969", durationSeconds: 181 }]]);
  expect(document.body.textContent).toContain("Looks like Some Singer · Winter Album");
  expect(document.querySelector("button")).toBeNull();
});

it("tells a guest there is no match when only the channel name was found", async () => {
  asGuest();
  apiCall.mockResolvedValue({ resolved: true, basis: "channel", artist: "uploader1969", title: "Winter Song" });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: upload } as never }); await settle();
  document.querySelector("button")!.click(); await settle();
  expect(document.body.textContent).toContain("No confident match found.");
  expect(document.body.textContent).not.toContain("Looks like");
});

it("puts a known artist in front of the title for a guest's lookup", async () => {
  asGuest();
  apiCall.mockResolvedValue({ resolved: false });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: { ...track, title: "Winter Song", artist: "Some Singer" } } as never }); await settle();
  document.querySelector("button")!.click(); await settle();
  expect(apiCall).toHaveBeenCalledWith("resolve_youtube_display_artist", { videoId: "abc", title: "Some Singer - Winter Song", channel: "Some Singer" });
});

it("offers nothing to a guest who may not search online", async () => {
  asGuest(false);
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track: upload } as never }); await settle();
  expect(document.body.textContent).toBe("");
  expect(apiCall).not.toHaveBeenCalled();
});

it("shows a failure without the error class", async () => {
  apiCall.mockImplementation(async (command: string) => { if (command === "list_enrichment_suggestions") return { item: null }; throw new Error("The catalogs did not answer"); });
  instance = mount(YoutubeEnrichment, { target: document.body, props: { track } as never }); await settle();
  document.querySelector("button")!.click(); await settle();
  expect(document.querySelector("[role=status]")?.textContent).toBe("The catalogs did not answer");
});
