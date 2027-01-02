// @vitest-environment jsdom
import { providerLabel } from "./lib/download-display";
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const confirmMock = vi.hoisted(() => vi.fn());
vi.mock("./lib/confirm.svelte", () => ({ confirmDialog: confirmMock }));
const phoneMock = vi.hoisted(() => ({ on: false }));
vi.mock("./lib/phone.svelte", async importOriginal => ({ ...(await importOriginal<typeof import("./lib/phone.svelte")>()), isPhone: () => phoneMock.on }));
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
    expect(rowStatus(job("a", "completed", { import: { status: "failed", message: "The server refused the file" } })).label).toBe("Done · Import failed: The server refused the file");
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
  afterEach(() => { phoneMock.on = false; cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });
  function render(jobs: DownloadJob[], handler: (tool: string, args: unknown) => unknown = () => ({}), props: Record<string, unknown> = {}) {
    vi.spyOn(api, "call").mockImplementation((async (tool: string, args?: unknown) => {
      calls.push([tool, args]);
      if (tool === "download_jobs") {
        const wanted = (args as { operationId?: string }).operationId;
        const items = wanted ? jobs.filter(item => (item.track.provenance as Record<string, unknown>).downloadOperationId === wanted) : jobs;
        return { items, total: items.length, facets: { sources: ["youtube", "slskd"], artists: ["Band", "Other"], albums: ["Album"], formats: ["opus", "flac"] } };
      }
      return handler(tool, args);
    }) as never);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadsList, { target, props }); cleanup = () => unmount(instance);
    return target;
  }
  const settle = async () => { for (let i = 0; i < 5; i++) { await Promise.resolve(); await tick(); } };

  it("does not claim zero downloads while loading or after loading failed", async () => {
    let fail!: (reason: Error) => void;
    const target = render([]);
    vi.mocked(api.call).mockImplementation((() => new Promise((_, reject) => { fail = reject; })) as typeof api.call);
    cleanup!(); target.remove();
    const again = document.createElement("div"); document.body.append(again);
    const instance = mount(DownloadsList, { target: again, props: {} }); cleanup = () => unmount(instance);
    await settle();
    expect(again.textContent).toContain("Loading downloads…");
    expect(again.textContent).not.toContain("0 downloads");
    fail(new Error("Server not reachable."));
    await settle();
    expect(again.querySelector('[role="alert"]')?.textContent).toContain("Server not reachable.");
    expect(again.textContent).not.toContain("0 downloads");
    expect(again.textContent).not.toContain("Your queue is clear");
  });

  it("says what the Downloads playlist holds when it differs from the download records", async () => {
    const target = render([job("a", "completed")], () => ({}), { playlistTracks: 125 });
    await settle();
    expect(target.querySelector('[data-testid="list-count"]')?.textContent).toBe("1 download · 125 tracks in the Downloads playlist");
  });

  it("shows each download as a row with its status and where it went", async () => {
    const target = render([job("a", "downloading"), job("b", "failed", { error: "No source" }), job("c", "completed", { fileMissing: true, destination: "server", server: "junco" })]);
    await settle();
    const rows = [...target.querySelectorAll(".download-row")].map(row => row.querySelector(".download-row-status")?.textContent?.trim());
    expect(rows).toEqual(["Downloading 40%", "Failed: No source", "File missing · On junco"]);
    expect(target.querySelector('[role="search"] input')).not.toBeNull();
  });

  it("on a phone has no button bar: page actions are in ⋯ and Retry sits beside the row", async () => {
    phoneMock.on = true;
    const opened = vi.fn();
    const target = render([job("a", "failed")], () => ({}), { onDownloadedTracks: opened, playlistTracks: 125 });
    await settle();
    expect(target.querySelector(".download-list-bar")).toBeNull();
    expect(target.querySelector('[data-testid="list-count"]')).toBeNull();
    const retry = [...target.querySelectorAll(".download-row button")].find(b => b.textContent === "Retry")!;
    expect(retry.closest(".phone-row-copy")).toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Download actions"]')!.click();
    await settle();
    const entry = (label: string) => [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes(label));
    for (const label of ["Select", "Remove deleted or unavailable", "125 tracks"]) expect(entry(label)).toBeDefined();
    expect(entry("Refresh")).toBeUndefined();
    entry("Downloaded tracks")!.click();
    await settle();
    expect(opened).toHaveBeenCalledTimes(1);
  });

  it("shows the error without the empty state when the first load fails", async () => {
    vi.spyOn(api, "call").mockImplementation((async () => { throw new Error("host unreachable"); }) as never);
    const target = document.createElement("div"); document.body.append(target);
    const instance = mount(DownloadsList, { target, props: {} }); cleanup = () => unmount(instance);
    await settle();
    expect(target.textContent).toContain("host unreachable");
    expect(target.textContent).not.toContain("Your queue is clear");
  });

  it("offers Retry import on a finished download whose import failed, and re-runs only that", async () => {
    const target = render(
      [job("a", "completed", { import: { status: "failed", message: "Confirmed 0 of 1 files" } }), job("b", "completed", { import: { status: "imported" } })],
      (tool, args) => (tool === "retry_download_import" ? ((args as { dryRun?: boolean }).dryRun ? { planned: { plan: { rerun: ["a"] } } } : { retried: true, result: { status: "imported" } }) : {}),
    );
    await settle();
    const rows = [...target.querySelectorAll(".download-row")];
    expect(rows[0]!.querySelector(".download-row-status")?.textContent).toContain("Import failed");
    const buttons = (row: Element) => [...row.querySelectorAll("button")].filter(b => b.textContent?.trim() === "Retry import");
    expect(buttons(rows[1]!)).toHaveLength(0);
    buttons(rows[0]!)[0]!.click();
    await settle();
    expect(calls.filter(([tool]) => tool === "retry_download_import").map(([, args]) => args)).toEqual([{ jobId: "a", dryRun: true }, { jobId: "a" }]);
  });

  it("asks the host to filter by status", async () => {
    const target = render([job("a", "failed")]);
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>('[role="group"][aria-label="Status"] button')].find(b => b.textContent === "Failed")!.click();
    await new Promise(resolve => setTimeout(resolve, 300)); await settle();
    expect(calls.filter(([tool]) => tool === "download_jobs").map(([, args]) => (args as { status?: string }).status)).toContain("failed");
  });

  it("removes deleted or unavailable records after one confirm with the count", async () => {
    const confirm = confirmMock; confirm.mockReset(); confirm.mockResolvedValue(true);
    const target = render([job("a", "failed")], (tool, args) => (tool === "remove_unavailable_downloads" ? ((args as { dryRun?: boolean }).dryRun ? { planned: { removed: 3 } } : { removed: 3 }) : {}));
    await settle();
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Remove deleted or unavailable"))!.click();
    await settle();
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(String(confirm.mock.calls[0]![0])).toContain("Remove 3 download records");
    expect(calls.filter(([tool]) => tool === "remove_unavailable_downloads").map(([, args]) => args)).toEqual([{ dryRun: true }, {}]);
    // Declining removes nothing.
    calls.length = 0; confirm.mockResolvedValue(false);
    [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent?.includes("Remove deleted or unavailable"))!.click();
    await settle();
    expect(calls.filter(([tool, args]) => tool === "remove_unavailable_downloads" && !(args as { dryRun?: boolean }).dryRun)).toHaveLength(0);
  });

  it("sends every filter to the host so it applies to all downloads", async () => {
    const target = render([job("a", "completed")]);
    await settle();
    const choose = async (group: string, label: string) => {
      [...target.querySelectorAll<HTMLButtonElement>(`[role="group"][aria-label="${group}"] button`)].find(b => b.textContent === label)!.click();
      await new Promise(resolve => setTimeout(resolve, 300)); await settle();
    };
    await choose("Source", providerLabel("slskd"));
    await choose("Artist", "Other");
    await choose("Album", "Album");
    await choose("Format", "flac");
    await choose("Date", "Last 7 days");
    const last = calls.filter(([tool]) => tool === "download_jobs").slice(-1)[0]![1] as Record<string, unknown>;
    expect(last).toMatchObject({ source: "slskd", artist: "Other", album: "Album", format: "flac" });
    expect(typeof last.since).toBe("string");
    // The choices come from the host's facets, not from the loaded page.
    expect([...target.querySelectorAll('[role="group"][aria-label="Artist"] button')].map(o => o.textContent)).toEqual(["Any", "Band", "Other"]);
  });

  it("shows an album operation as one collapsible group with its tracks", async () => {
    const inAlbum = (id: string, state: string) => job(id, state, { track: { id: `t-${id}`, title: `Track ${id}`, artist: "Band", album: "Album", provenance: { downloadOperationId: "op1" } } });
    const target = render([inAlbum("x", "completed"), inAlbum("y", "downloading"), job("z", "queued")], tool => (tool === "list_download_operations" ? { items: [{ operationId: "op1", kind: "album", name: "Capacity", state: "downloading", counts: { requested: 2, completed: 1 } }, { operationId: "op2", kind: "track", name: "Single", state: "completed", counts: {} }] } : {}));
    await settle();
    expect(target.querySelectorAll(".download-group")).toHaveLength(1);
    expect(target.querySelectorAll(".download-row")).toHaveLength(1);
    const head = target.querySelector<HTMLButtonElement>(".download-group-head")!;
    expect(head.getAttribute("aria-label")).toBe("Capacity, Album · 1/2 tracks");
    expect(head.getAttribute("aria-expanded")).toBe("false");
    head.click(); await settle();
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect([...target.querySelectorAll(".download-group .phone-row-title")].map(t => t.textContent)).toEqual(["Track x", "Track y"]);
    expect(calls).toContainEqual(["download_jobs", { operationId: "op1", limit: 100 }]);
    head.click(); await settle();
    expect(target.querySelector(".download-group .download-row")).toBeNull();
  });

  it("shows chapter origin and missing status together", async () => {
    const item = job("a", "completed", { fileMissing: true });
    item.track.provenance = { chapter: { parentTrackId: "youtube:session", parentTitle: "Album" } };
    const target = render([item]);
    await settle();
    expect(target.querySelector(".chapter-link")?.textContent).toBe("from Album");
    expect(target.querySelector(".download-row-status")?.textContent).toContain("File missing");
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

  it("opens the download action menu from a row's more button and removes the record after its confirm step", async () => {
    const target = render([job("a", "failed", { error: "No source" })]);
    await settle();
    expect(target.querySelector(".phone-row-menu")).not.toBeNull();
    target.querySelector<HTMLButtonElement>(".phone-row-menu")!.click();
    await settle();
    const remove = document.body.querySelector<HTMLButtonElement>('.download-menu [data-action="removeRecord"]')!;
    expect(remove).not.toBeNull();
    remove.click();
    await settle();
    expect(calls).toContainEqual(["remove_download_job", { jobId: "a" }]);
  });
});
