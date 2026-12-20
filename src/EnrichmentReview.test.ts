// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import EnrichmentReview from "./EnrichmentReview.svelte";
let instance: ReturnType<typeof mount> | undefined;
afterEach(async () => { if (instance) { await unmount(instance); instance = undefined; } document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 10; i++) await Promise.resolve(); await tick(); }
const row = (id: string, state: string) => ({ trackId: id, state, match: { source: "spotify", artist: "Artist", album: "Album" }, changes: [{ field: "artist", value: "Artist" }], track: { id, title: `Title ${id}`, artist: "" } });

it("lists suggestions and auto-applied changes and acts on a row", async () => {
  let suggestions = [row("youtube:a", "suggested")];
  const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === "list_enrichment_suggestions") return args?.status === "suggested" ? { total: suggestions.length, items: suggestions } : { total: 1, items: [row("youtube:b", "applied")] };
    if (command === "accept_enrichment_suggestion") { suggestions = []; return {}; }
    throw new Error(`Unexpected ${command}`);
  });
  const onChanged = vi.fn();
  instance = mount(EnrichmentReview, { target: document.body, props: { open: true, call, onChanged } as never }); await settle();
  expect(document.body.textContent).toContain("Suggestions (1)");
  expect(document.body.textContent).toContain("Looks like Artist · Album · Spotify");
  expect(document.body.textContent).toContain("Filled artist");
  const accept = [...document.querySelectorAll("button")].find(b => b.textContent === "Accept")!;
  accept.click(); await settle();
  expect(call).toHaveBeenCalledWith("accept_enrichment_suggestion", { trackId: "youtube:a" });
  expect(onChanged).toHaveBeenCalled();
  expect(document.body.textContent).toContain("Suggestions (0)");
  expect([...document.querySelectorAll("button")].some(b => b.textContent === "Undo")).toBe(true);
});

it("identifies a local retag and offers undo after confirmation", async () => {
  const item = { trackId: "local:b", updatedAt: "revision-1", match: { source: "local-retag", artist: "Tester", title: "First Song" } };
  let state = "suggested";
  const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === "list_enrichment_suggestions") return args?.status === state ? { total: 1, items: [item] } : { total: 0, items: [] };
    state = "applied";
    return {};
  });
  instance = mount(EnrichmentReview, { target: document.body, props: { open: true, call } as never }); await settle();
  expect(document.body.textContent).toContain("same recording as Tester · First Song (retagged)");
  const button = (label: string) => [...document.querySelectorAll("button")].find(b => b.textContent === label)!;
  button("Accept").click(); await settle();
  expect(call).toHaveBeenCalledWith("accept_enrichment_suggestion", { trackId: "local:b", revision: "revision-1" });
  expect(document.body.textContent).toContain("Merged with Tester · First Song");
  button("Undo").click(); await settle();
  expect(call).toHaveBeenCalledWith("undo_enrichment", { trackId: "local:b" });
});

it("pages through Applied and can undo an older merge", async () => {
  const rows = Array.from({ length: 51 }, (_, i) => row(String(i), "applied"));
  const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
    if (command === "undo_enrichment") throw new Error("Cannot safely undo");
    const start = Number(args?.offset);
    return args?.status === "applied" ? { total: rows.length, items: rows.slice(start, start + Number(args?.limit)) } : { total: 0, items: [] };
  });
  instance = mount(EnrichmentReview, { target: document.body, props: { open: true, call } as never }); await settle();
  const more = () => [...document.querySelectorAll("button")].find(b => b.textContent === "Show more");
  more()!.click(); await settle();
  expect(more()).toBeUndefined();
  const buttons = document.querySelectorAll<HTMLButtonElement>("li button");
  expect(buttons).toHaveLength(51);
  buttons[50].click(); await settle();
  expect(call).toHaveBeenCalledWith("undo_enrichment", { trackId: "50" });
  expect(document.querySelector('[role="alert"]')?.textContent).toContain("Cannot safely undo");
});
