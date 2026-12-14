// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import DownloadsList from "./DownloadsList.svelte";
import * as api from "./lib/api";
import { activeFilterCount, filterJobs, NO_FILTERS, rowStatus, serverNote } from "./lib/download-list";
import type { DownloadJob } from "./lib/types";

const job = (id: string, state: string, extra: Record<string, unknown> = {}) => ({
  id, state, progress: 40, error: null, createdAt: "2026-12-13T10:00:00Z", outputProfile: "source",
  track: { id: `t-${id}`, title: `Song ${id}`, artist: id === "d" ? "Other" : "Band", album: "Album", provenance: {} },
  candidate: { id: "c", provider: "youtube", url: "", title: "x", formats: [{ id: "251", extension: "opus" }] },
  ...extra,
}) as unknown as DownloadJob;

describe("download row status", () => {
  it("names every state the way the list shows it", () => {
    expect(rowStatus(job("a", "queued")).label).toBe("Queued");
    expect(rowStatus(job("a", "downloading")).label).toBe("Downloading 40%");
    expect(rowStatus(job("a", "completed")).label).toBe("Done");
    expect(rowStatus(job("a", "failed", { error: "No source" })).label).toBe("Failed: No source");
    expect(rowStatus(job("a", "cancelled")).label).toBe("Cancelled");
    expect(rowStatus(job("a", "completed", { fileMissing: true })).label).toBe("File missing");
    expect(serverNote(job("a", "completed", { destination: "server", server: "junco" }))).toBe("On junco");
    expect(serverNote(job("a", "completed"))).toBe("");
  });
  it("filters by source, artist, album, format, date and text", () => {
    const jobs = [job("a", "completed"), job("d", "completed", { createdAt: "2026-11-01T00:00:00Z" })];
    const now = Date.parse("2026-12-14T00:00:00Z");
    expect(filterJobs(jobs, { ...NO_FILTERS, artist: "Other" }, now).map(j => j.id)).toEqual(["d"]);
    expect(filterJobs(jobs, { ...NO_FILTERS, date: "week" }, now).map(j => j.id)).toEqual(["a"]);
    expect(filterJobs(jobs, { ...NO_FILTERS, format: "opus", source: "YouTube", album: "Album" }, now)).toHaveLength(2);
    expect(filterJobs(jobs, { ...NO_FILTERS, query: "song d" }, now).map(j => j.id)).toEqual(["d"]);
    expect(activeFilterCount("failed", { ...NO_FILTERS, artist: "Band" })).toBe(2);
  });
});

describe("DownloadsList", () => {
  let cleanup: (() => void) | undefined;
  const calls: Array<[string, unknown]> = [];
  beforeEach(() => {
    calls.length = 0;
    globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  });
  afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });
  function render(jobs: DownloadJob[], handler: (tool: string, args: unknown) => unknown = () => ({})) {
    vi.spyOn(api, "call").mockImplementation((async (tool: string, args?: unknown) => {
      calls.push([tool, args]);
      if (tool === "download_jobs") return { items: jobs, total: jobs.length };
      return handler(tool, args);
    }) as never);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadsList, { target, props: {} }); cleanup = () => unmount(instance);
    return target;
  }
  const settle = async () => { for (let i = 0; i < 5; i++) { await Promise.resolve(); await tick(); } };

  it("shows each download as a row with its status and where it went", async () => {
    const target = render([job("a", "downloading"), job("b", "failed", { error: "No source" }), job("c", "completed", { fileMissing: true, destination: "server", server: "junco" })]);
    await settle();
    const rows = [...target.querySelectorAll(".download-row")].map(row => row.querySelector(".download-row-status")?.textContent?.trim());
    expect(rows).toEqual(["Downloading 40%", "Failed: No source", "File missing · On junco"]);
    expect(target.querySelector('[role="search"] input')).not.toBeNull();
  });

  it("asks the host to filter by status", async () => {
    const target = render([job("a", "failed")]);
    await settle();
    const select = target.querySelector<HTMLSelectElement>('select[aria-label="Filter by status"]')!;
    select.value = "failed"; select.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(calls.filter(([tool]) => tool === "download_jobs").map(([, args]) => (args as { status?: string }).status)).toContain("failed");
  });

  it("removes deleted or unavailable records after one confirm with the count", async () => {
    const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
    const target = render([job("a", "failed")], (tool, args) => (tool === "remove_unavailable_downloads" ? ((args as { dryRun?: boolean }).dryRun ? { planned: { removed: 3 } } : { removed: 3 }) : {}));
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Remove deleted or unavailable"))!.click();
    await settle();
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(String(confirm.mock.calls[0]![0])).toContain("Remove 3 download records");
    expect(calls.filter(([tool]) => tool === "remove_unavailable_downloads").map(([, args]) => args)).toEqual([{ dryRun: true }, {}]);
    // Declining removes nothing.
    calls.length = 0; confirm.mockReturnValue(false);
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Remove deleted or unavailable"))!.click();
    await settle();
    expect(calls.filter(([tool, args]) => tool === "remove_unavailable_downloads" && !(args as { dryRun?: boolean }).dryRun)).toHaveLength(0);
  });

  it("selects rows with the shared selection bar and retries the failed ones", async () => {
    const target = render([job("a", "failed"), job("b", "completed")]);
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".download-list-bar button")].find(b => b.textContent === "Select")!.click();
    await settle();
    expect(target.querySelector('[role="toolbar"]')).not.toBeNull();
    target.querySelector<HTMLInputElement>('input[aria-label="Select Song a"]')!.click();
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>(".download-selection-extra button")].find(b => b.textContent?.startsWith("Retry"))!.click();
    await settle();
    expect(calls).toContainEqual(["retry_download", { jobId: "a" }]);
  });
});
