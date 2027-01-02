// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
// @ts-expect-error Match the browser runtime for reactive controlled props.
import { writable, fromStore } from "../node_modules/svelte/src/store/index-client.js";
import { HttpTransport } from "./lib/http-transport";
import { setTransport, transport } from "./lib/transport";
import * as layout from "./lib/phone.svelte";
import DirectoryBrowser from "./DirectoryBrowser.svelte";
import type { DirectoryBrowserSnapshot } from "./DirectoryBrowser.svelte";
import type { DirectoryAudioFile, DirectoryBrowsePage, DirectoryBrowserRoot, DirectoryScanJob } from "./lib/directory-browser";
import type { Track } from "./lib/types";

const root: DirectoryBrowserRoot = { id: "root-one", name: "Music", path: "/home/test/Music" };
const track: Track = { id: "recording-one", provider: "local", providerId: "hash-one", sourceUrl: "local:hash-one", artist: "Artist", title: "Track", favorite: false, localPath: "/home/test/Music/Track.flac", assetId: "asset-one", provenance: {} };
const file: DirectoryAudioFile = { path: track.localPath!, name: "Track.flac", assetId: "asset-one", track };
function browse(overrides: Partial<DirectoryBrowsePage> = {}): DirectoryBrowsePage {
  return { rootId: root.id, path: root.path, relativePath: "", breadcrumbs: [{ name: root.name, relativePath: "" }], directories: [], files: [file], total: 1, offset: 0, limit: 200, ...overrides };
}
let cleanup: (() => void) | undefined;
beforeEach(() => {
  document.body.innerHTML = "";
  vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => { callback(0); return 1; });
});
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 10; i++) await Promise.resolve(); await tick(); }
function deferred<T = unknown>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
function render(call: (command: string, args?: Record<string, unknown>) => Promise<unknown>, onPlayFile = vi.fn(), props: Record<string,unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(DirectoryBrowser, { target, props: { call, onPlayFile, ...props } });
  cleanup = () => unmount(instance);
  return { target, onPlayFile };
}
function renderWithSnapshots(call: (command: string, args?: Record<string, unknown>) => Promise<unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(DirectoryBrowser, { target, props: { call } });
  cleanup = () => unmount(instance);
  return { target, api: instance as unknown as { getSnapshot: () => DirectoryBrowserSnapshot; restoreSnapshot: (snapshot: DirectoryBrowserSnapshot) => Promise<void> } };
}

describe("DirectoryBrowser", () => {
  it("says it is loading, then shows the error without claiming there are no folders", async () => {
    let fail!: (reason: Error) => void;
    const { target } = render(() => new Promise((_, reject) => { fail = reject; }));
    await settle();
    expect(target.textContent).toContain("Loading folders…");
    expect(target.textContent).not.toContain("No folders registered yet");
    fail(new Error("Server not reachable."));
    await settle();
    expect(target.querySelector('[role="alert"]')?.textContent).toContain("Server not reachable.");
    expect(target.textContent).not.toContain("No folders registered yet");
    expect(target.textContent).not.toContain("Loading folders…");
  });

  it("indexes the opened folder into the library on its own and shows only a status line", async () => {
    let polls = 0;
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse();
      if (command === "index_folder") return { rootId: root.id, started: true };
      if (command === "get_folder_index_status") {
        polls++;
        return { items: [polls === 1 ? { rootId: root.id, state: "indexing", total: 340, done: 120, added: 120, failed: 0, missing: 0 } : { rootId: root.id, state: "done", total: 340, done: 340, added: 340, failed: 0, missing: 0 }] };
      }
      throw Error(command + JSON.stringify(args));
    });
    const { target } = render(call);
    await settle();
    expect(call).toHaveBeenCalledWith("index_folder", { rootId: root.id });
    expect(target.textContent).toContain("Indexing 120 of 340…");
    const labels = [...target.querySelectorAll("button")].map(b => b.textContent ?? "");
    expect(labels.some(l => l.includes("Import to library") || l.includes("Rescan"))).toBe(false);
    expect(call).not.toHaveBeenCalledWith("preview_local_folder_import", expect.anything());
  });

  it.each([false, true])("shows a granted folder's songs as soon as they are indexed (phone: %s)", async (phone) => {
    // A granted Android folder has no host path: every file arrives with path "" and only a relative path.
    const isPhone = vi.spyOn(layout, "isPhone").mockReturnValue(phone);
    let indexed = false;
    const files = () => ["one.flac", "two.flac"].map((name) => ({ name, path: "", relativePath: name, assetId: indexed ? name : null, track: indexed ? { ...track, id: name, title: `Zz ${name.slice(0, 3)}` } : null })) as unknown as DirectoryAudioFile[];
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: files(), total: 2 });
      if (command === "index_folder") return { started: true };
      if (command === "get_folder_index_status") { indexed = true; return { items: [{ rootId: root.id, state: "done", total: 2, done: 2, added: 2, failed: 0, missing: 0 }] }; }
      throw Error(command);
    });
    const { target } = render(call);
    await settle(); await settle(); await settle();
    isPhone.mockRestore();
    expect(target.textContent).not.toContain("Metadata unavailable");
    expect(target.textContent).toContain("Zz one");
    expect(target.textContent).toContain("Zz two");
  });

  it("shows a granted folder's only song after a scan on the phone", async () => {
    const isPhone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
    let indexed = false;
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [{ name: "one.flac", path: "", relativePath: "one.flac", assetId: null, track: indexed ? { ...track, title: "Zz one" } : null }] as unknown as DirectoryAudioFile[] });
      if (command === "start_directory_browser_scan") { indexed = true; return { jobId: "j", rootId: root.id, state: "completed", total: 1, completed: 1, inspected: 1, indexed: 1, reused: 0, failed: 0 }; }
      throw Error(command);
    });
    const { target } = render(call);
    await settle(); await settle();
    expect(target.textContent).toContain("Metadata unavailable");
    target.querySelector<HTMLButtonElement>('button[aria-label="Folder actions"]')!.click(); await settle();
    [...document.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Scan folder")!.click();
    await settle(); await settle();
    isPhone.mockRestore();
    expect(call).toHaveBeenCalledWith("start_directory_browser_scan", { rootId: root.id });
    expect(target.textContent).toContain("Zz one");
  });

  it("says how many files could not be read once indexing ends", async () => {
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse();
      if (command === "index_folder") return { started: true };
      if (command === "get_folder_index_status") return { items: [{ rootId: root.id, state: "done", total: 5, done: 5, added: 3, failed: 2, missing: 0 }] };
      throw Error(command);
    });
    const { target } = render(call);
    await settle();
    expect(target.textContent).toContain("2 files in this folder could not be read.");
    expect(target.textContent).not.toContain("Indexing");
  });

  it("never shows raw call error text when the sort availability check fails", async () => {
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse();
      if (command === "start_directory_browser_sort_availability") throw Error("WebCallError: Directory root is not registered");
      return {};
    });
    const { target } = render(call);
    await settle();
    expect(target.textContent).not.toContain("WebCallError");
    expect(target.textContent).not.toContain("not registered");
  });

  it("adds a folder by typed path where the host has no native picker", async () => {
    const previous = transport();
    const http = new HttpTransport();
    setTransport(http);
    try {
      const added = { id: "new", name: "Tunes" };
      let roots: unknown[] = [];
      const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
        if (command === "list_directory_browser_roots") return roots;
        if (command === "add_directory_browser_root") { roots = [{ ...added, path: "" }]; return { ...added, path: "" }; }
        if (command === "browse_directory_browser") return browse({ rootId: String(args?.rootId) });
        // The web transport now reaches the sort-availability job too.
        if (command === "start_directory_browser_sort_availability") return { jobId: "job-1", rootId: String(args?.rootId), relativePath: "", state: "running", completed: 0, total: 1, fields: null, error: null };
        if (command === "get_directory_browser_sort_availability" || command === "cancel_directory_browser_sort_availability") return { jobId: "job-1", rootId: "", relativePath: "", state: "completed", completed: 1, total: 1, fields: [false, false, false, false, false, false, false, false, false, false], error: null };
        throw Error(command);
      });
      const { target } = render(call);
      await settle();
      const input = target.querySelector<HTMLInputElement>('[aria-label="Folder path on this device"]')!;
      input.value = "/storage/emulated/0/Music";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      await settle();
      target.querySelector<HTMLFormElement>("form.directory-add-path")!.requestSubmit();
      await settle();
      expect(call).toHaveBeenCalledWith("add_directory_browser_root", { path: "/storage/emulated/0/Music" });
    } finally { setTransport(previous); }
  });
  it.each([false, true])("browses phone web roots without host commands (registered=%s)", async registered => {
    const previous = transport();
    const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
    const http = new HttpTransport();
    setTransport(http);
    try {
      const second = { id: "second", name: root.name, path: "" };
      const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
        if (command === "list_directory_browser_roots") return registered ? [{ ...root, path: "" }, second] : [];
        if (command === "browse_directory_browser") return browse({ rootId: String(args?.rootId) });
        throw Error(command);
      });
      const { target } = render(call);
      await settle();
      expect(target.textContent).not.toContain("Add a folder to browse");
      if (registered) {
        const rows = [...target.querySelectorAll<HTMLButtonElement>(".phone-folder-row > .phone-row-main")];
        expect(rows.map(row => row.textContent!.replace(/[^A-Za-z0-9() ]/g, "").trim())).toEqual(["Music (1)", "Music (2)"]);
        expect(target.querySelector('[aria-label="Folder root"]')).toBeNull();
        rows[1].click();
        await settle();
        expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ rootId: second.id, relativePath: "" }));
      } else expect(target.querySelector('[aria-label="Folder path on this device"]')).not.toBeNull();
      expect(call.mock.calls.every(([command]) => http.supports(command))).toBe(true);
    } finally {
      setTransport(previous);
      phone.mockRestore();
    }
  });

  it("keeps sort fields enabled while summary is pending, then disables only absent values", async () => {
    const fields = [false, true, false, true, false, false, false, false, false, false] as const;
    const call=vi.fn(async(command:string)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return browse();
      if(command==="start_directory_browser_sort_availability")return {jobId:"summary-1",rootId:root.id,relativePath:"",state:"running",completed:0,total:1,fields:null,error:null};
      if(command==="get_directory_browser_sort_availability")return {jobId:"summary-1",rootId:root.id,relativePath:"",state:"completed",completed:1,total:1,fields,error:null};
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call); await settle();
    const sort=target;
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Checking sort fields");
    expect(target.querySelector('[data-sort="title"]')?.getAttribute('aria-disabled') === 'true').toBe(false);
    await new Promise(resolve=>setTimeout(resolve,10)); await settle();
    expect(target.querySelector('[data-sort="title"]')).toBeNull(); // unavailable fields are not listed
    expect(target.querySelector('[data-sort="duration"]')?.getAttribute('aria-disabled') === 'true').toBe(false);
    expect(target.querySelector('[data-sort="filename"]')?.getAttribute('aria-disabled') === 'true').toBe(false);
  });

  it("cancels a summary that finishes starting after the view is destroyed", async () => {
    const started=deferred<unknown>();
    const call=vi.fn((command:string)=>{
      if(command==="list_directory_browser_roots")return Promise.resolve([root]);
      if(command==="browse_directory_browser")return Promise.resolve(browse());
      if(command==="start_directory_browser_sort_availability")return started.promise;
      if(command==="cancel_directory_browser_sort_availability")return Promise.resolve({});
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call); await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("Checking sort fields");
    cleanup?.(); cleanup=undefined;
    started.resolve({jobId:"late-summary",rootId:root.id,relativePath:"",state:"running",completed:0,total:1});
    await settle();
    expect(call).toHaveBeenCalledWith("cancel_directory_browser_sort_availability",{jobId:"late-summary"});
  });

  it("uses availability returned by the global filtered browse without starting a duplicate summary", async () => {
    const fields = [false, false, false, true, false, false, false, false, false, false] as const;
    const call=vi.fn(async(command:string)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return browse({sortAvailability:fields});
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call); await settle();
    expect(target.querySelector('[data-sort="duration"]')?.getAttribute('aria-disabled') === 'true').toBe(false);
    expect(target.querySelector('[data-sort="title"]')).toBeNull();
    expect(call).not.toHaveBeenCalledWith("start_directory_browser_sort_availability", expect.anything());
  });

  it("lists sub-folders above the files and words the empty state by what is missing", async () => {
    const call=vi.fn(async(command:string)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return browse({files:[],total:0,directories:[{name:"Album",relativePath:"Album"}]});
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call); await settle();
    expect(target.querySelector('[aria-label="Folders"]')?.textContent).toContain("Album");
    expect(target.textContent).toContain("No audio files directly in this folder.");
    expect(target.textContent).not.toContain("match these filters");
  });
  it("keeps sort options enabled and reports a failed summary instead of treating it as unavailable", async () => {
    const call=vi.fn(async(command:string)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return browse();
      if(command==="start_directory_browser_sort_availability")return {jobId:"summary-fail",rootId:root.id,relativePath:"",state:"failed",completed:0,total:1,fields:null,error:"metadata index unavailable"};
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call); await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("metadata index unavailable");
    expect(target.querySelector('[data-sort="title"]')?.getAttribute('aria-disabled') === 'true').toBe(false);
  });
  it("uses sidebar-controlled locations and compact breadcrumbs without duplicate navigation", async () => {
    const state=writable({location:{rootId:root.id,relativePath:"Jazz"},revision:0});const model=fromStore(state);const onLocationChange=vi.fn();
    const call=vi.fn(async(command:string,args?:Record<string,unknown>)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return browse({relativePath:String(args?.relativePath),breadcrumbs:args?.relativePath?[{name:"Music",relativePath:""},{name:"Jazz",relativePath:"Jazz"}]:[{name:"Music",relativePath:""}],directories:[{name:"Subfolder",relativePath:"Jazz/Subfolder"}]});
      throw Error(`Unexpected ${command}`);
    });
    const target=document.createElement("div");document.body.append(target);
    const instance=mount(DirectoryBrowser,{target,props:{call,onLocationChange,get location(){return model.current.location},get rootRegistryRevision(){return model.current.revision}}});cleanup=()=>unmount(instance);await settle();
    expect(call).toHaveBeenCalledWith("browse_directory_browser",expect.objectContaining({rootId:root.id,relativePath:"Jazz",offset:0,limit:200,query:"",sortField:"filename",sortDirection:"asc"}));
    expect(target.querySelector('[aria-label="Choose music folder"]')).toBeNull();
    expect(target.querySelector('[aria-label="Subfolders"]')).toBeNull();
    target.querySelector<HTMLButtonElement>('[aria-label="Folder path"] button')!.click();await settle();
    expect(onLocationChange).toHaveBeenCalledWith({rootId:root.id,relativePath:""}, expect.objectContaining({reason:"user",previousSnapshot:expect.objectContaining({location:{rootId:root.id,relativePath:"Jazz"}})}));
    state.set({location:{rootId:root.id,relativePath:"Jazz"},revision:1});await settle();
    expect(call.mock.calls.filter(([command])=>command==="list_directory_browser_roots")).toHaveLength(2);
    expect(target.querySelector('[aria-current="location"]')?.textContent).toBe("Jazz");
  });

  it("adds from the empty fallback and notifies the shared registry and location",async()=>{
    const onRootsChanged=vi.fn(),onLocationChange=vi.fn();
    const call=vi.fn(async(command:string)=>{
      if(command==="list_directory_browser_roots")return [];
      if(command==="choose_directory_browser_root")return {path:root.path};
      if(command==="add_directory_browser_root")return root;
      if(command==="browse_directory_browser")return browse();
      throw Error(`Unexpected ${command}`);
    });
    const {target}=render(call,vi.fn(),{onRootsChanged,onLocationChange});await settle();
    target.querySelector<HTMLButtonElement>(".directory-empty-state button")!.click();await settle();
    expect(onRootsChanged).toHaveBeenCalledTimes(1);expect(onLocationChange).toHaveBeenCalledWith({rootId:root.id,relativePath:""}, expect.objectContaining({reason:"user",previousSnapshot:expect.objectContaining({location:null})}));
    expect(target.querySelector('[aria-label="Play Track"]')).not.toBeNull();
  });

  it("uses playlist rows for audio while preserving unavailable-file rows in the mixed directory order", async () => {
    const unavailable: DirectoryAudioFile = { path: "/home/test/Music/Unindexed.flac", name: "Unindexed.flac", track: null };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [file, unavailable], total: 2 });
      throw Error(`Unexpected ${command}`);
    });
    const { target } = render(call); await settle();

    expect(target.querySelector(".track-list-viewport")?.classList.contains("playlist")).toBe(true);
    const rows = [...target.querySelectorAll<HTMLLIElement>(".shared-track-list > li")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector(".position-play")?.getAttribute("aria-label")).toBe("Play Track");
    expect(rows[0]?.querySelector(".track-position")?.textContent).toBe("1");
    expect(rows[1]?.classList.contains("track-status-row")).toBe(true);
    expect(rows[1]?.getAttribute("role")).toBe("status");
    expect(rows[1]?.textContent).toContain("Unindexed.flac");
    expect(rows[1]?.querySelector(".position-play")).toBeNull();
  });

  it("ignores a stale directory response after an external location change",async()=>{
    let finish!:(page:DirectoryBrowsePage)=>void;
    const state=writable({rootId:root.id,relativePath:"Old"});const model=fromStore(state);
    const call=vi.fn(async(command:string,args?:Record<string,unknown>)=>{
      if(command==="list_directory_browser_roots")return [root];
      if(command==="browse_directory_browser")return args?.relativePath==="Old"?new Promise<DirectoryBrowsePage>(resolve=>finish=resolve):browse({relativePath:"New",files:[{...file,name:"New.flac",path:root.path+"/New.flac"}]});
      throw Error(`Unexpected ${command}`);
    });
    const target=document.createElement("div");document.body.append(target);const instance=mount(DirectoryBrowser,{target,props:{call,get location(){return model.current}}});cleanup=()=>unmount(instance);await settle();
    state.set({rootId:root.id,relativePath:"New"});await settle();
    finish(browse({relativePath:"Old"}));await settle();
    expect(target.querySelector('[aria-label="Play Track"]')).not.toBeNull();expect(target.textContent).toContain("New.flac");
    expect(call).toHaveBeenCalledWith("browse_directory_browser",expect.objectContaining({rootId:root.id,relativePath:"New",offset:0,limit:200,query:"",sortField:"filename",sortDirection:"asc"}));
  });

  it("cancels an older same-location snapshot restore before it can append or scroll", async () => {
    const pending = deferred<DirectoryBrowsePage>();
    let matchingCalls = 0;
    const newerFile = { ...file, name: "New snapshot.flac", path: "/home/test/Music/New snapshot.flac" };
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") {
        if (args?.query === "same query") {
          matchingCalls++;
          return matchingCalls === 1 ? pending.promise : browse({ files: [newerFile], total: 2 });
        }
        return browse();
      }
      throw new Error(`Unexpected command ${command}`);
    });
    const { target, api } = renderWithSnapshots(call); await settle();
    const base = api.getSnapshot();
    const oldRestore = api.restoreSnapshot({ ...base, query: "same query", loadedCount: 2, scrollTop: 12 });
    await settle();
    await api.restoreSnapshot({ ...base, query: "same query", loadedCount: 1, scrollTop: 91 });
    const viewport = target.querySelector<HTMLElement>(".track-list-viewport")!;
    viewport.scrollTop = 37;
    pending.resolve(browse({ files: [{ ...file, name: "Old snapshot.flac", path: "/home/test/Music/Old snapshot.flac" }], total: 2 }));
    await oldRestore; await settle();
    expect(target.textContent).toContain("New snapshot.flac");
    expect(target.textContent).not.toContain("Old snapshot.flac");
    expect(call).not.toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ query: "same query", offset: 1 }));
    expect(viewport.scrollTop).toBe(37);
  });

  it("snapshots pending filter controls without old loaded rows or scroll and cancels the debounce on restore", async () => {
    vi.useFakeTimers();
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [{ ...file, name: `${String(args?.query || "initial")}.flac` }] });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target, api } = renderWithSnapshots(call); await settle();
    const viewport = target.querySelector<HTMLElement>(".track-list-viewport")!;
    viewport.scrollTop = 73;
    const input = target.querySelector<HTMLInputElement>('[aria-label="Filter directory tracks"]')!;
    input.value = "pending query"; input.dispatchEvent(new Event("input", { bubbles: true }));
    const snapshot = api.getSnapshot();
    expect(snapshot.query).toBe("pending query");
    expect(snapshot.loadedCount).toBe(0);
    expect(snapshot.scrollTop).toBe(0);
    const beforeRestore = call.mock.calls.filter(([command]) => command === "browse_directory_browser").length;
    await api.restoreSnapshot(snapshot); await settle();
    await vi.advanceTimersByTimeAsync(250); await settle();
    expect(call.mock.calls.filter(([command]) => command === "browse_directory_browser")).toHaveLength(beforeRestore + 1);
    expect(target.textContent).toContain("pending query.flac");
  });

  it("invalidates a restoring request immediately when the user edits the filter", async () => {
    vi.useFakeTimers();
    const pending = deferred<DirectoryBrowsePage>();
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return args?.query === "slow query" ? pending.promise : browse();
      throw new Error(`Unexpected command ${command}`);
    });
    const { target, api } = renderWithSnapshots(call); await settle();
    const snapshot = { ...api.getSnapshot(), query: "slow query", loadedCount: 1, scrollTop: 44 };
    const restoring = api.restoreSnapshot(snapshot); await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Filter directory tracks"]')!;
    input.value = "new filter"; input.dispatchEvent(new Event("input", { bubbles: true }));
    const pendingSnapshot = api.getSnapshot();
    expect(pendingSnapshot.query).toBe("new filter");
    expect(pendingSnapshot.loadedCount).toBe(0);
    expect(pendingSnapshot.scrollTop).toBe(0);
    pending.resolve(browse({ files: [{ ...file, name: "Stale old restore.flac" }] }));
    await restoring; await settle();
    expect(target.textContent).not.toContain("Stale old restore.flac");
    expect(call).not.toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ query: "new filter" }));
  });

  it("keeps a root scan while browsing its children and cancels only when changing roots",async()=>{
    vi.useFakeTimers();
    const other={...root,id:"root-two",name:"Other"};
    const running:DirectoryScanJob={jobId:"root-scan",rootId:root.id,state:"running",completed:1,indexed:1,failed:0};
    const state=writable({rootId:root.id,relativePath:""});const model=fromStore(state);
    const call=vi.fn(async(command:string,args?:Record<string,unknown>)=>{
      if(command==="list_directory_browser_roots")return [root,other];
      if(command==="browse_directory_browser")return browse({rootId:String(args?.rootId),relativePath:String(args?.relativePath)});
      if(command==="start_directory_browser_scan"||command==="get_directory_browser_scan")return running;
      if(command==="cancel_directory_browser_scan")return {...running,state:"cancelled"};
      throw Error(`Unexpected ${command}`);
    });
    const target=document.createElement("div");document.body.append(target);const instance=mount(DirectoryBrowser,{target,props:{call,get location(){return model.current}}});cleanup=()=>unmount(instance);await settle();
    target.querySelector<HTMLButtonElement>(".directory-toolbar button:last-child")!.click();await settle();
    state.set({rootId:root.id,relativePath:"Jazz"});await settle();
    expect(call.mock.calls.filter(([command])=>command==="cancel_directory_browser_scan")).toHaveLength(0);
    expect(target.textContent).toContain("Scanning files");
    state.set({rootId:other.id,relativePath:"Live"});await settle();
    expect(call).toHaveBeenCalledWith("cancel_directory_browser_scan",{jobId:running.jobId});
    expect(call).toHaveBeenCalledWith("browse_directory_browser",expect.objectContaining({rootId:other.id,relativePath:"Live",offset:0,limit:200,query:"",sortField:"filename",sortDirection:"asc"}));
    expect(target.textContent).not.toContain("Scanning files");
  });

  it("pages files by path occurrence and passes the exact indexed asset to playback", async () => {
    const duplicate = { ...file, path: "/home/test/Music/Copy/Track.flac", name: "Copy/Track.flac", assetId: "asset-two", track: { ...track, assetId: "asset-two", localPath: "/home/test/Music/Copy/Track.flac" } };
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return Number(args?.offset) === 0
        ? browse({ files: [file], total: 2 })
        : browse({ files: [duplicate], total: 2, offset: 1 });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target, onPlayFile } = render(call); await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Play Track"]')!.click();
    expect(onPlayFile).toHaveBeenCalledWith(file, track);
    target.querySelector<HTMLButtonElement>(".directory-load-more button")!.click(); await settle();
    expect(target.querySelectorAll(".shared-track-list li")).toHaveLength(2);
    target.querySelectorAll<HTMLButtonElement>(".shared-track-list .track-title")[1]!.click();
    expect(onPlayFile).toHaveBeenLastCalledWith(duplicate, duplicate.track);
    expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ rootId: root.id, relativePath: "", offset: 1, limit: 200, sortField: "filename", sortDirection: "asc" }));
  });

  it("opens an indexed local recording's album from its album name", async () => {
    const albumTrack = { ...track, album: "Local Album" };
    const albumFile = { ...file, track: albumTrack };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [albumFile] });
      throw new Error(`Unexpected command ${command}`);
    });
    const onTrackAlbum = vi.fn();
    const { target } = render(call, vi.fn(), { onTrackAlbum }); await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Open album Local Album"]')!.click();
    expect(onTrackAlbum).toHaveBeenCalledWith(albumTrack);
  });

  it("keeps unindexed files visible but unavailable for playback until scanning indexes them", async () => {
    const unindexed = { path: "/home/test/Music/new.flac", name: "new.flac", track: null };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [unindexed] });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target, onPlayFile } = render(call); await settle();
    expect(target.textContent).toContain("Metadata unavailable");
    expect(target.querySelector(".track-status-row button")).toBeNull();
    expect(onPlayFile).not.toHaveBeenCalled();
  });

  it("on desktop gives a folder without files no track filter and lets its folders use the height", async () => {
    const folders = [{ name: "Jazz", relativePath: "Jazz" }];
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => command === "list_directory_browser_roots" ? [root]
      : command === "browse_directory_browser" ? browse(args?.relativePath ? { relativePath: "Jazz", directories: folders } : { directories: folders, files: [], total: 0 }) : {});
    const { target } = render(call); await settle(); await settle();
    expect(target.querySelector('[aria-label="Filter directory tracks"]')).toBeNull();
    expect(target.querySelector(".directory-subfolders")!.classList.contains("alone")).toBe(true);
    target.querySelector<HTMLButtonElement>(".directory-subfolders button")!.click(); await settle(); await settle();
    expect(target.querySelector('[aria-label="Filter directory tracks"]')).not.toBeNull();
    expect(target.querySelector(".directory-subfolders")!.classList.contains("alone")).toBe(false);
  });

  it("enables an internal scroll viewport for a folder below the shared list threshold", async () => {
    const files = Array.from({ length: 56 }, (_, index) => ({
      path: `/home/test/Music/track-${index}.flac`, name: `track-${index}.flac`, track: null,
    }));
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files, total: files.length });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target } = render(call); await settle();
    expect(target.querySelector(".directory-list-scroll")?.classList.contains("virtualized")).toBe(true);
    expect(target.querySelector(".track-list-viewport")?.classList.contains("virtualized")).toBe(true);
  });

  it("keeps a short folder scrollable when a small window leaves less room than its rows need", async () => {
    const files = Array.from({ length: 20 }, (_, index) => ({
      path: `/home/test/Music/short-${index}.flac`, name: `short-${index}.flac`, track: null,
    }));
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files, total: files.length });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target } = render(call); target.style.cssText = "height: 260px; display: flex; flex-direction: column; overflow: hidden";
    await settle();
    const scrollHost = target.querySelector<HTMLElement>(".directory-list-scroll")!;
    expect(scrollHost.classList.contains("virtualized")).toBe(false);
    expect(getComputedStyle(scrollHost).overflowY).toBe("auto");
  });

  it("uses global directory query, sort, and fractional duration bounds before paging", async () => {
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [file], total: 17, offset: Number(args?.offset ?? 0) });
      throw new Error(`Unexpected command ${command}`);
    });
    const { target } = render(call); await settle();
    vi.useFakeTimers();
    const query = target.querySelector<HTMLInputElement>('[aria-label="Filter directory tracks"]')!;
    query.value = "live set"; query.dispatchEvent(new Event("input", { bubbles: true }));
    [...target.querySelectorAll<HTMLButtonElement>(".fp-chip")].find(button => button.textContent === "Under 3 min")!.click();
    await vi.advanceTimersByTimeAsync(250); await settle();
    expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({
      rootId: root.id, relativePath: "", offset: 0, limit: 200, query: "live set", sortField: "filename", sortDirection: "asc", durationMax: 180,
    }));
    target.querySelector<HTMLButtonElement>('[data-sort="artist"]')!.click(); await settle();
    expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ sortField: "artist", offset: 0, query: "live set", durationMax: 180 }));
    target.querySelector<HTMLButtonElement>('.sm-dir button[aria-pressed="false"]')!.click(); await settle();
    expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ sortDirection: "desc", offset: 0 }));
    expect(target.querySelector(".directory-load-more button")?.textContent).toBe("Load more files (16 remaining)");
    // Free-text duration bounds are replaced by presets, so an invalid duration can no longer be entered.
  });

  it("keeps the folder release range in browse, sort availability and whole-folder playback", async () => {
    const datedTrack = { ...track, releaseDate: "1985-06" };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [{ ...file, track: datedTrack }], total: 2 });
      if (command === "start_directory_browser_sort_availability") {
        return { jobId: "release-summary", state: "completed", fields: [true, true, true, true, true, true, true, true, true, true] };
      }
      throw new Error(`Unexpected command ${command}`);
    });
    const onPlayAll = vi.fn();
    const { target } = render(call, vi.fn(), { onPlayAll });
    await settle();
    const from = target.querySelector<HTMLInputElement>('[aria-label="Released from"]')!;
    from.value = "1985";
    from.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(call.mock.calls.filter(([command]) => command === "browse_directory_browser")).toHaveLength(1);

    target.querySelector<HTMLButtonElement>(".fp-release-apply")!.click();
    await settle();
    expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ rootId: root.id, offset: 0, releaseFrom: "1985" }));
    expect(call).toHaveBeenCalledWith("start_directory_browser_sort_availability", expect.objectContaining({ rootId: root.id, releaseFrom: "1985" }));
    target.querySelector<HTMLButtonElement>(".directory-collection-actions .collection-play")!.click();
    expect(onPlayAll).toHaveBeenCalledExactlyOnceWith([datedTrack], false, expect.objectContaining({ view: "folder", rootId: root.id, releaseFrom: "1985" }));
  });

  it("uses shared track actions while keeping repeated file paths as separate occurrences", async () => {
    const duplicate = { ...file, path: "/home/test/Music/Copy/Track.flac", name: "Copy/Track.flac" };
    const unindexed = { path: "/home/test/Music/New.flac", name: "New.flac", track: null };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse({ files: [file, unindexed, duplicate], total: 3 });
      throw new Error(`Unexpected command ${command}`);
    });
    const onPlayFile = vi.fn(); const onFavorite = vi.fn(); const onAddSelectedToPlaylist = vi.fn();
    const { target } = render(call, onPlayFile, { onFavorite, onAddSelectedToPlaylist }); await settle();
    const rows = [...target.querySelectorAll(".shared-track-list > li")];
    expect(rows).toHaveLength(3);
    expect(rows[0]?.textContent).toContain("Track");
    expect(rows[1]?.textContent).toContain("New.flac");
    expect(rows[1]?.textContent).toContain("Metadata unavailable");
    expect(rows[1]?.querySelector("button")).toBeNull();
    expect(rows[2]?.textContent).toContain("Track");
    expect(target.querySelectorAll('.shared-track-list button[aria-label="Add Track to Liked Songs"]')).toHaveLength(2);
    expect(target.querySelector('[aria-label="Filter directory tracks"]')).not.toBeNull();
    expect(target.querySelector('[data-sort="title"]')).not.toBeNull();
    expect(target.querySelector(".select-track")).toBeNull();
    target.querySelector<HTMLButtonElement>(".start-selection")!.click();
    await settle();
    const checkboxes = target.querySelectorAll<HTMLInputElement>('[aria-label="Select Track for playlist"]');
    checkboxes[0]!.click(); await settle();
    target.querySelectorAll<HTMLInputElement>('[aria-label="Select Track for playlist"]')[1]!.click();
    await settle();
    target.querySelector<HTMLButtonElement>(".add-selected")!.click();
    expect(onAddSelectedToPlaylist).toHaveBeenCalledWith([track, duplicate.track]);
    target.querySelectorAll<HTMLButtonElement>(".shared-track-list .track-title")[1]!.click();
    expect(onPlayFile).toHaveBeenCalledWith(duplicate, duplicate.track);
  });

  it("reports scan progress and allows cancellation without claiming files were removed", async () => {
    const calls: string[] = [];
    const running: DirectoryScanJob = { jobId: "scan-one", rootId: root.id, state: "running", completed: 3, indexed: 2, failed: 1, total: 20 };
    const call = vi.fn(async (command: string) => {
      calls.push(command);
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse();
      if (command === "start_directory_browser_scan") return running;
      if (command === "get_directory_browser_scan") return running;
      if (command === "cancel_directory_browser_scan") return { ...running, state: "cancelled" };
      throw new Error(`Unexpected command ${command}`);
    });
    const { target } = render(call); await settle();
    target.querySelector<HTMLButtonElement>(".directory-toolbar button:last-child")!.click(); await settle();
    expect(target.querySelector('[role="status"]')?.textContent).toContain("3 of 20 checked");
    target.querySelector<HTMLButtonElement>(".directory-scan-status button")!.click(); await settle();
    expect(call).toHaveBeenCalledWith("cancel_directory_browser_scan", { jobId: running.jobId });
    expect(target.textContent).toContain("Any files already indexed remain available");
    expect(calls).not.toContain("delete_directory_contents");
  });

  it("waits for the worker's terminal cancellation status before reporting cancellation", async () => {
    vi.useFakeTimers();
    let cancellationObserved = false;
    const running: DirectoryScanJob = { jobId: "scan-delayed", rootId: root.id, state: "running", completed: 1, indexed: 1, failed: 0 };
    const call = vi.fn(async (command: string) => {
      if (command === "list_directory_browser_roots") return [root];
      if (command === "browse_directory_browser") return browse();
      if (command === "start_directory_browser_scan") return running;
      if (command === "get_directory_browser_scan") return cancellationObserved ? { ...running, state: "cancelled" } : running;
      if (command === "cancel_directory_browser_scan") { cancellationObserved = true; return running; }
      throw new Error(`Unexpected command ${command}`);
    });
    const { target } = render(call); await settle();
    target.querySelector<HTMLButtonElement>(".directory-toolbar button:last-child")!.click(); await settle();
    target.querySelector<HTMLButtonElement>(".directory-scan-status button")!.click(); await settle();
    expect(target.textContent).not.toContain("Directory scan canceled.");
    await vi.advanceTimersByTimeAsync(500); await settle();
    expect(target.textContent).toContain("Directory scan canceled. Any files already indexed remain available.");
  });

  describe("phone folder navigation", () => {
    const sub = (name: string, relativePath: string) => ({ name, relativePath });
    function phoneCall(roots: DirectoryBrowserRoot[]) {
      return vi.fn(async (command: string, args?: Record<string, unknown>) => {
        if (command === "list_directory_browser_roots") return roots;
        if (command === "browse_directory_browser") {
          const rel = String(args?.relativePath ?? "");
          const parts = rel ? rel.split("/") : [];
          const breadcrumbs = [{ name: roots[0].name, relativePath: "" }, ...parts.map((name, i) => ({ name, relativePath: parts.slice(0, i + 1).join("/") }))];
          return browse({ rootId: String(args?.rootId), relativePath: rel, breadcrumbs, directories: parts.length ? [] : [sub("Jazz", "Jazz"), sub("Rock", "Rock")], files: parts.length ? [file] : [], total: parts.length ? 1 : 0 });
        }
        throw Error(command);
      });
    }
    const buttons = (target: HTMLElement) => [...target.querySelectorAll<HTMLButtonElement>("button")];
    it("opens a single root directly, lists folders first, enters a folder and goes up", async () => {
      const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
      try {
        const call = phoneCall([root]);
        const { target } = render(call);
        await settle();
        expect(target.querySelector('select')).toBeNull();
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Jazz", "Rock"]);
        expect(target.querySelector<HTMLButtonElement>(".phone-folder-up")!.disabled).toBe(true);
        // No files here: only the subfolder filter has something to find.
        expect(target.querySelector('[aria-label="Filter directory tracks"]')).toBeNull();
        expect(target.querySelector('[aria-label="Filter subfolders"]')).not.toBeNull();
        target.querySelectorAll<HTMLButtonElement>(".phone-folder-row > .phone-row-main")[0].click();
        await settle();
        expect(call).toHaveBeenCalledWith("browse_directory_browser", expect.objectContaining({ relativePath: "Jazz" }));
        expect(target.querySelector("[aria-current=location]")!.textContent).toBe("Jazz");
        expect(target.querySelector(".shared-track-list")).not.toBeNull();
        expect(target.querySelector('[aria-label="Filter directory tracks"]')).not.toBeNull();
        target.querySelector<HTMLButtonElement>(".phone-folder-up")!.click();
        await settle();
        expect(call.mock.calls.filter(([c, a]) => c === "browse_directory_browser" && (a as {relativePath:string}).relativePath === "").length).toBe(2);
      } finally { phone.mockRestore(); }
    });
    it("navigates with breadcrumb taps", async () => {
      const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
      try {
        const call = phoneCall([root]);
        const { target } = render(call);
        await settle();
        target.querySelectorAll<HTMLButtonElement>(".phone-folder-row > .phone-row-main")[1].click();
        await settle();
        const crumb = [...target.querySelectorAll<HTMLButtonElement>(".phone-folder-path button")].find(b => b.textContent === root.name)!;
        crumb.click();
        await settle();
        expect(target.querySelectorAll(".phone-folder-row > .phone-row-main").length).toBe(2);
      } finally { phone.mockRestore(); }
    });
    it("lists several roots first, then up from a root returns to the roots list", async () => {
      const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
      try {
        const second = { id: "second", name: "Audiobooks", path: "/b" };
        const call = phoneCall([root, second]);
        const { target } = render(call);
        await settle();
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Music", "Audiobooks"]);
        const changeName = async (label: string, value: string) => {
          const input = target.querySelector<HTMLInputElement>(`[aria-label="${label}"]`)!;
          const before = call.mock.calls.length;
          input.value = value;
          input.dispatchEvent(new Event("input", { bubbles: true }));
          await settle();
          expect(call.mock.calls).toHaveLength(before);
        };
        await changeName("Filter music folders", "audio");
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Audiobooks"]);
        await changeName("Filter music folders", "");
        target.querySelectorAll<HTMLButtonElement>(".phone-folder-row > .phone-row-main")[0].click();
        await settle();
        await changeName("Filter subfolders", "jAz");
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Jazz"]);
        expect(target.querySelector(".phone-folder-up")!.hasAttribute("disabled")).toBe(false);
        target.querySelector<HTMLButtonElement>(".phone-folder-up")!.click();
        await settle();
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Music", "Audiobooks"]);
      } finally { phone.mockRestore(); }
    });
    it("has one filter field in a folder with files: it narrows the subfolders too, and Play all is in the menu", async () => {
      const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
      try {
        const call = vi.fn(async (command: string) => {
          if (command === "list_directory_browser_roots") return [root];
          if (command === "browse_directory_browser") return browse({ directories: [{ name: "Jazz", relativePath: "Jazz" }, { name: "Rock", relativePath: "Rock" }], files: [file], total: 1 });
          return undefined;
        });
        const { target } = render(call, vi.fn(), { onPlayAll: vi.fn() });
        await settle();
        expect(target.querySelector('[aria-label="Filter subfolders"]')).toBeNull();
        expect(target.querySelector(".directory-collection-actions")).toBeNull();
        const field = target.querySelector<HTMLInputElement>('[aria-label="Filter directory tracks"]')!;
        field.value = "jaz";
        field.dispatchEvent(new Event("input", { bubbles: true }));
        await settle();
        expect([...target.querySelectorAll(".phone-folder-row .phone-row-title")].map(n => n.textContent)).toEqual(["Jazz"]);
      } finally { phone.mockRestore(); }
    });
    it("keeps only Up, the path and one actions menu visible; the rest lives in the menu", async () => {
      const phone = vi.spyOn(layout, "isPhone").mockReturnValue(true);
      try {
        const onPlayAll = vi.fn(), onQueueAll = vi.fn();
        const { target } = render(phoneCall([root]), vi.fn(), { onPlayAll, onQueueAll });
        await settle();
        target.querySelectorAll<HTMLButtonElement>(".phone-folder-row > .phone-row-main")[0].click();
        await settle();
        expect(target.querySelector(".directory-view-tools")).toBeNull();
        const startSelection = target.querySelector(".start-selection"); expect(startSelection === null || startSelection.classList.contains("sr-only")).toBe(true); // keyboard/screen-reader only, never a visible control
        const bar = [...target.querySelectorAll(".phone-folder-bar > button, .phone-folder-bar .phone-folder-more")];
        expect(bar.length).toBe(2);
        target.querySelector<HTMLButtonElement>(".phone-folder-more")!.click();
        await settle();
        const items = [...document.querySelectorAll<HTMLButtonElement>('dialog.phone-sheet .sheet-row')];
        expect(items.map(i => i.textContent!.trim()).slice(0, 3)).toEqual(["Play all", "Shuffle", "Add to queue"]);
        items[1].click();
        await settle();
        expect(onPlayAll).toHaveBeenCalledWith([track], true, expect.objectContaining({ view: "folder", rootId: expect.any(String), relativePath: expect.any(String), sortField: expect.any(String) }));
        expect(document.querySelector('dialog.phone-sheet')).toBeNull();
      } finally { phone.mockRestore(); }
    });
  });
});

describe("DirectoryBrowser first folder", () => {
  let cleanupTransport = () => {};
  it("keeps the path form after a rejected folder, so a corrected path can be sent", async () => {
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command === "list_directory_browser_roots") return [];
      if (command === "add_directory_browser_root") {
        if (args?.path === "/wrong") throw new Error("That folder does not exist.");
        return { id: "r1", name: "Music", path: "/music" };
      }
      return null;
    });
    const previous = transport();
    setTransport(new HttpTransport());
    cleanupTransport = () => setTransport(previous);
    const { target } = render(call);
    await settle();
    const send = async (path: string) => {
      const input = target.querySelector<HTMLInputElement>(".directory-empty-state form input")!;
      input.value = path; input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector(".directory-empty-state form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await settle();
    };
    await send("/wrong");
    expect(target.textContent).toContain("That folder does not exist.");
    expect(target.querySelector(".directory-empty-state form")).not.toBeNull();
    await send("/music");
    expect(call).toHaveBeenCalledWith("add_directory_browser_root", { path: "/music" });
    expect(call.mock.calls.filter(([command]) => command === "list_directory_browser_roots")).toHaveLength(1);
    cleanupTransport();
  });
});
