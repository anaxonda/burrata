// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ServerDownloads from "./ServerDownloads.svelte";
import * as api from "./lib/api";

const row = (id: string, requestedBy: string, title = "") => ({
  id, state: "completed", progress: 100, createdAt: "2026-12-18T10:00:00Z", outputProfile: "source", title: title || "Untitled recording", requestedBy,
  track: { id: `t${id}`, title, artist: "Band", album: "Album", provenance: {} },
  candidate: { id: "c", provider: "slskd", url: "", title: "x" },
});
const settle = async () => { for (let i = 0; i < 6; i++) { await Promise.resolve(); await tick(); } };

describe("ServerDownloads", () => {
  let instance: unknown;
  afterEach(() => { if (instance) unmount(instance); instance = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });

  it("lists every server download with who asked and filters by device", async () => {
    const call = vi.spyOn(api, "call").mockImplementation((async (_command: string, args?: Record<string, unknown>) => ({
      items: args?.requestedBy ? [row("2", "Phone")] : [row("1", "Laptop"), row("2", "Phone")], total: args?.requestedBy ? 1 : 2,
      devices: [{ requestedBy: "Laptop", count: 1 }, { requestedBy: "Phone", count: 1 }],
    })) as never);
    instance = mount(ServerDownloads, { target: document.body, props: { refreshKey: 0 } }); await settle();
    expect(call).toHaveBeenCalledWith("list_server_downloads", expect.objectContaining({ limit: 50, offset: 0 }));
    expect(document.body.textContent).toContain("Requested by Laptop");
    expect(document.body.textContent).toContain("Requested by Phone");
    const select = document.querySelector<HTMLSelectElement>('select[aria-label="Requested by"]')!;
    select.value = "Phone"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(call).toHaveBeenCalledWith("list_server_downloads", expect.objectContaining({ requestedBy: "Phone" }));
    expect(document.body.textContent).not.toContain("Requested by Laptop");
  });

  it("shows nothing when the host refuses a device that is not the owner", async () => {
    vi.spyOn(api, "call").mockRejectedValue(new Error("Only the server's owner can see the downloads of other devices"));
    instance = mount(ServerDownloads, { target: document.body, props: { refreshKey: 0 } }); await settle();
    expect(document.querySelector(".server-downloads")).toBeNull();
  });
});
