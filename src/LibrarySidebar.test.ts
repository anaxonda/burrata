// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte's internal browser runtime has no public declarations.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import LibrarySidebar from "./LibrarySidebar.svelte";
import LibrarySidebarRadioArtworkHarness from "./LibrarySidebarRadioArtworkHarness.svelte";

let destroy: (() => void) | undefined;
const originalShowModal = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {
    configurable: true, value(this: HTMLDialogElement) { this.open = true; },
  });
});
afterEach(() => {
  destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); vi.unstubAllGlobals();
  if (originalShowModal) Object.defineProperty(HTMLDialogElement.prototype, "showModal", originalShowModal);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
});
async function settle() { for (let i = 0; i < 6; i++) await Promise.resolve(); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(LibrarySidebar, { target, props: {
    view: "library", collections: [], browserImports: [], activeCollectionId: "", onNavigate: vi.fn(),
    onPlaylist: vi.fn(), onSource: vi.fn(), onImport: vi.fn(), onSettings: vi.fn(), onDownloads: vi.fn(), activeJobs: 0,
    ...props,
  } as never });
  destroy = () => unmount(instance);
  return target;
}
function renderWithStationUpdates(initialStations: Record<string, unknown>[], call: (command: string, args?: Record<string, unknown>) => Promise<unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(LibrarySidebarRadioArtworkHarness, { target, props: { initialStations, call } as never }) as unknown as {
    updateStations: (stations: Record<string, unknown>[]) => void;
  };
  destroy = () => unmount(instance);
  return { target, updateStations: instance.updateStations };
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => { resolve = done; });
  return { promise, resolve };
}
const recoveredImage = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/3S8AAAAASUVORK5CYII=";

describe("LibrarySidebar for a guest", () => {
  it("has a Radio entry only when it is offered, and never the host's stations", async () => {
    const onNavigate = vi.fn();
    const radioStations = [{ id: "main", name: "Host station", streamUrl: "https://radio.example/a", sourceUrl: "" }];
    let target = render({ restrictedLibrary: true, showRadio: true, radioStations, onNavigate });
    await settle();
    target.querySelector<HTMLButtonElement>('.library-primary [aria-label="Radio"]')!.click();
    expect(onNavigate).toHaveBeenCalledWith("radio");
    expect(target.textContent).not.toContain("Host station");
    expect(target.textContent).not.toContain("Add station");
    destroy?.(); document.body.innerHTML = "";
    target = render({ restrictedLibrary: true });
    await settle();
    expect(target.querySelector('.library-primary [aria-label="Radio"]')).toBeNull();
  });
});

describe("LibrarySidebar provider presets", () => {
  it("collapses open groups and folders while leaving each group independently expandable", async () => {
    const target = render({
      sections: [{ id: "section", name: "Crate" }],
      assignments: { assigned: "section" },
      collections: [{ id: "assigned", name: "Filed playlist", trackCount: 3 }],
    });
    await settle();
    expect(target.querySelectorAll(".library-scroll details[open]").length).toBeGreaterThan(1);
    target.querySelector<HTMLButtonElement>('[aria-label="Collapse all sidebar items"]')!.click();
    await settle();
    expect(target.querySelectorAll(".library-scroll details[open]")).toHaveLength(0);
    expect(target.querySelector('[aria-label="Expand folder tree"]')).not.toBeNull();
    expect(target.querySelector<HTMLDivElement>("#sidebar-personal-playlists")?.hidden).toBe(true);
    target.querySelector<HTMLElement>(".radio-section summary")!.click();
    await settle();
    expect(target.querySelector<HTMLDetailsElement>(".radio-section")?.open).toBe(true);
    expect(target.querySelectorAll(".library-scroll details[open]")).toHaveLength(1);
  });
  it("opens the section actions with Shift+F10 and keeps focus on the heading after Escape", async () => {
    const onImport = vi.fn();
    const onCreateSection = vi.fn();
    const target = render({ onImport, onCreateSection });
    await settle();
    const heading = target.querySelector<HTMLButtonElement>(".personal-playlists-toggle")!;
    const dispatchShortcut = () => heading.dispatchEvent(new KeyboardEvent("keydown", {
      key: "F10", shiftKey: true, bubbles: true, cancelable: true,
    }));
    heading.focus();
    dispatchShortcut();
    await settle();
    const menu = () => target.querySelector<HTMLDialogElement>('dialog[aria-label="Playlist actions"]');
    expect(menu()?.open).toBe(true);
    expect(document.activeElement?.textContent).toBe("New playlist");
    document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await settle();
    expect(menu()).toBeNull();
    expect(document.activeElement).toBe(heading);

    dispatchShortcut();
    await settle();
    [...menu()!.querySelectorAll<HTMLButtonElement>("[role=menuitem]")].find(button => button.textContent === "New playlist section…")!.click();
    await settle();
    const name = target.querySelector<HTMLInputElement>('[aria-label="New section name"]')!;
    expect(document.activeElement).toBe(name);
    name.value = "Weekend sets";
    name.dispatchEvent(new Event("input", { bubbles: true }));
    name.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    expect(onCreateSection).toHaveBeenCalledWith("Weekend sets");
    expect(onImport).not.toHaveBeenCalled();
  });

  it("offers creation actions on the sidebar without replacing a playlist’s own menu", async () => {
    const onImport = vi.fn();
    const onPlaylistContext = vi.fn();
    const onSelectFolder = vi.fn();
    const onAddRadio = vi.fn();
    const root = { id: "dj", name: "DJ", path: "/music/DJ" };
    const call = vi.fn(async (command: string) => {
      if (command === "choose_directory_browser_root") return { path: root.path };
      if (command === "add_directory_browser_root") return root;
      return [];
    });
    const target = render({
      call, onImport, onPlaylistContext, onSelectFolder, onAddRadio,
      collections: [{ id: "playlist", name: "Existing playlist", trackCount: 0 }],
    });
    await settle();
    const rightClick = (selector: string) => target.querySelector(selector)!.dispatchEvent(new MouseEvent("contextmenu", {
      bubbles: true, cancelable: true, clientX: 70, clientY: 120,
    }));
    const choose = (text: string) => [...target.querySelectorAll<HTMLButtonElement>("dialog [role=menuitem]")]
      .find(button => button.textContent === text)!.click();

    vi.stubGlobal("innerWidth", 340);
    rightClick(".library-scroll");
    await settle();
    const position = target.querySelector<HTMLDialogElement>('dialog[aria-label="Sidebar actions"]')!.style;
    expect(parseFloat(position.left)).toBeGreaterThanOrEqual(8);
    expect(parseFloat(position.left)).toBeLessThanOrEqual(12);
    choose("New playlist");
    expect(onImport).toHaveBeenCalledOnce();
    await settle();

    rightClick(".folder-tree-title");
    await settle();
    choose("Add or create folder…");
    await settle();
    expect(call).toHaveBeenCalledWith("add_directory_browser_root", { path: root.path });
    expect(onSelectFolder).toHaveBeenCalledWith({ rootId: root.id, relativePath: "" });

    rightClick(".radio-section summary");
    await settle();
    choose("Add radio station…");
    expect(onAddRadio).toHaveBeenCalledOnce();
    await settle();

    rightClick(".collection-card");
    await settle();
    expect(onPlaylistContext).toHaveBeenCalledWith("playlist", expect.any(MouseEvent));
    expect(target.querySelector("dialog")).toBeNull();
  });

  it("loads playlist artwork in one batch and preserves playlist navigation", async () => {
    const onPlaylist=vi.fn();
    const call=vi.fn(async(command:string)=> command==='get_playlist_artwork' ? { one:[1,2,3,4].map(i=>`https://example.test/${i}.jpg`),two:['https://example.test/single.jpg'] } : []);
    const target=render({call,onPlaylist,collections:[{id:'one',name:'Collage playlist',trackCount:4},{id:'two',name:'Single cover playlist',trackCount:1}]});
    await settle();
    const requests=call.mock.calls.filter(([command])=>command==='get_playlist_artwork');
    expect(requests).toHaveLength(1);
    expect(call).toHaveBeenCalledWith('get_playlist_artwork',{collectionIds:['one','two']});
    const row=[...target.querySelectorAll<HTMLButtonElement>('.collection-card')].find(row=>row.textContent?.includes('Collage playlist'))!;
    expect(row.querySelectorAll('.collage img')).toHaveLength(4);
    row.click();expect(onPlaylist).toHaveBeenCalledWith('one');
  });

  it("shows saved station icons from either favicon field and keeps station actions", async () => {
    const onRadioStation = vi.fn();
    const onRadioContext = vi.fn();
    const stations = [
      { id: "modern", name: "Modern FM", faviconUrl: "https://example.com/modern.png", favicon: "https://example.com/old.png" },
      { id: "legacy", name: "Legacy FM", faviconUrl: "", favicon: "http://example.com/legacy.png" },
    ];
    const target = render({ view: "radio", activeRadioStationId: "modern", radioStations: stations, onRadioStation, onRadioContext });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(buttons.map(button => button.querySelector("img")?.getAttribute("src"))).toEqual([
      "https://example.com/modern.png", "https://example.com/legacy.png",
    ]);
    expect(buttons[0].classList.contains("active")).toBe(true);
    expect(buttons[0].querySelector("img")?.alt).toBe("");
    buttons[0].click();
    expect(onRadioStation).toHaveBeenCalledWith(stations[0]);
    buttons[1].dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    expect(onRadioContext).toHaveBeenCalledWith(stations[1], expect.any(MouseEvent));
  });

  it("keeps the playing radio highlighted outside Radio, independently of the selected station", async () => {
    const stations = [
      { id: "playing", name: "Playing Radio", country: "United States" },
      { id: "selected", name: "Selected Radio", country: "France" },
    ];
    const target = render({ view: "library", radioStations: stations, activeRadioStationId: "selected", playingRadioStationId: "playing" });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(buttons[0].classList.contains("playing")).toBe(true);
    expect(buttons[0].classList.contains("active")).toBe(true);
    expect(buttons[0].getAttribute("aria-current")).toBe("true");
    expect(buttons[0].textContent).toContain("Playing · United States");
    expect(buttons[1].classList.contains("playing")).toBe(false);
    expect(buttons[1].classList.contains("active")).toBe(false);
    expect(buttons[1].hasAttribute("aria-current")).toBe(false);
  });

  it("falls back to a radio symbol for missing or broken station icons", async () => {
    const target = render({ radioStations: [
      { id: "missing", name: "No Logo FM" },
      { id: "broken", name: "Broken Logo FM", faviconUrl: "https://example.com/broken.png" },
    ] });
    await settle();
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(buttons[0].querySelector(".radio-station-placeholder [data-icon]")?.getAttribute("data-icon")).toBe("radio");
    buttons[1].querySelector("img")!.dispatchEvent(new Event("error"));
    await settle();
    expect(buttons[1].querySelector("img")).toBeNull();
    expect(buttons[1].querySelector(".radio-station-placeholder [data-icon]")?.getAttribute("data-icon")).toBe("radio");
    expect(buttons[1].textContent).toContain("Broken Logo FM");
  });

  it("recovers a failed favicon through the host without a homepage", async () => {
    const call = vi.fn(async (command: string) => command === "resolve_radio_station_artwork" ? recoveredImage : []);
    const target = render({ call, radioStations: [
      { id: "know", name: "KNOW", faviconUrl: "http://www.mprnews.org/apple-touch-icon.png" },
    ] });
    await settle();
    const row = target.querySelector(".radio-section .playlist-card")!;
    row.querySelector("img")!.dispatchEvent(new Event("error"));
    await settle();
    expect(call).toHaveBeenCalledWith("resolve_radio_station_artwork", { stationId: "know" });
    expect(row.querySelector("img")?.getAttribute("src")).toBe(recoveredImage);
  });

  it("tries a station's own icon while a sibling's homepage lookup is pending", async () => {
    const pending = deferred<string | null>();
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command !== "resolve_radio_station_artwork") return [];
      return args?.stationId === "missing" ? pending.promise : recoveredImage;
    });
    const homepageUrl = "https://same.example/";
    const target = render({ call, radioStations: [
      { id: "missing", name: "Missing", homepageUrl },
      { id: "explicit", name: "Explicit", homepageUrl, faviconUrl: "https://same.example/favicon.ico" },
    ] });
    await settle();
    const rows = target.querySelectorAll(".radio-section .playlist-card");
    rows[1].querySelector("img")!.dispatchEvent(new Event("error"));
    await settle();
    expect(rows[1].querySelector("img")?.getAttribute("src")).toBe(recoveredImage);
    pending.resolve(null);
    await settle();
    expect(rows[0].querySelector("img")).toBeNull();
  });

  it("recovers all four Radio Paradise built-ins from one shared homepage request", async () => {
    const northImage = "data:image/png;base64,bm9ydGg=";
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command !== "resolve_radio_station_artwork") return [];
      return args?.stationId === "the-north" ? northImage : recoveredImage;
    });
    const stations = [
      ...["main", "mellow", "rock", "global"].map(id => ({
        id, name: `Radio Paradise · ${id}`, streamUrl: `https://stream.radioparadise.com/${id}`,
        homepageUrl: "https://radioparadise.com/",
      })),
      { id: "the-north", name: "The North 103.3", streamUrl: "https://thenorth1033.streamguys1.com/live", homepageUrl: "https://www.thenorth1033.org/" },
    ];
    const target = render({ call, radioStations: stations });
    await settle();
    const artworkCalls = call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork");
    const buttons = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(artworkCalls).toEqual([
      ["resolve_radio_station_artwork", { stationId: "main" }],
      ["resolve_radio_station_artwork", { stationId: "the-north" }],
    ]);
    expect(buttons.slice(0, 4).map(button => button.querySelector("img")?.getAttribute("src"))).toEqual(Array(4).fill(recoveredImage));
    expect(buttons[4].querySelector("img")?.getAttribute("src")).toBe(northImage);
  });

  it("keeps explicit station favicons ahead of shared homepage artwork and falls back after an error", async () => {
    const call = vi.fn(async (command: string) => command === "resolve_radio_station_artwork" ? recoveredImage : []);
    const target = render({ call, radioStations: [
      { id: "missing", name: "Missing Logo FM", homepageUrl: "https://radio.example/" },
      { id: "explicit", name: "Explicit Logo FM", faviconUrl: "https://cdn.example/logo.png", homepageUrl: "https://radio.example/" },
    ] });
    await settle();
    const rows = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(rows[1].querySelector("img")?.getAttribute("src")).toBe("https://cdn.example/logo.png");
    rows[1].querySelector("img")!.dispatchEvent(new Event("error"));
    await settle();
    expect(rows[1].querySelector("img")?.getAttribute("src")).toBe(recoveredImage);
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(1);
  });

  it("isolates explicit-favicon recovery from missing-favicon stations on the same homepage", async () => {
    const homepageImage = "data:image/png;base64,aG9tZXBhZ2U=";
    const explicitImage = "data:image/png;base64,ZXhwbGljaXQ=";
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command !== "resolve_radio_station_artwork") return [];
      return args?.stationId === "explicit" ? explicitImage : homepageImage;
    });
    const { target, updateStations } = renderWithStationUpdates([
      { id: "explicit", name: "Explicit Radio", faviconUrl: "https://cdn.example/logo.png", homepageUrl: "https://same.example/" },
    ], call);
    await settle();
    target.querySelector<HTMLButtonElement>(".radio-section .playlist-card img")!.dispatchEvent(new Event("error"));
    await settle();
    expect(target.querySelector(".radio-section .playlist-card img")?.getAttribute("src")).toBe(explicitImage);
    updateStations([
      { id: "explicit", name: "Explicit Radio", faviconUrl: "https://cdn.example/logo.png", homepageUrl: "https://same.example/" },
      { id: "missing", name: "Missing Radio", homepageUrl: "https://same.example/" },
    ]);
    await settle();
    const rows = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(2);
    expect(rows[0].querySelector("img")?.getAttribute("src")).toBe(explicitImage);
    expect(rows[1].querySelector("img")?.getAttribute("src")).toBe(homepageImage);
  });

  it("discards a stale homepage result and retries once through a still-current station", async () => {
    const stale = deferred<string | null>();
    const oldHomepageImage = "data:image/png;base64,b2xk";
    const currentHomepageImage = "data:image/png;base64,bmV3";
    const call = vi.fn(async (command: string, args?: Record<string, unknown>) => {
      if (command !== "resolve_radio_station_artwork") return [];
      return args?.stationId === "main" && call.mock.calls.filter(([name]) => name === command).length === 1
        ? stale.promise
        : currentHomepageImage;
    });
    const { target, updateStations } = renderWithStationUpdates([
      { id: "main", name: "Main", streamUrl: "https://stream.example/old", homepageUrl: "https://old.example/" },
      { id: "mellow", name: "Mellow", streamUrl: "https://stream.example/mellow", homepageUrl: "https://old.example/" },
    ], call);
    await settle();
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(1);
    updateStations([
      { id: "main", name: "Main", streamUrl: "https://stream.example/new", homepageUrl: "https://new.example/" },
      { id: "mellow", name: "Mellow", streamUrl: "https://stream.example/mellow", homepageUrl: "https://old.example/" },
    ]);
    await settle();
    stale.resolve(oldHomepageImage);
    await settle();
    const rows = [...target.querySelectorAll<HTMLButtonElement>(".radio-section .playlist-card")];
    expect(rows[0].querySelector("img")?.getAttribute("src")).toBe(currentHomepageImage);
    expect(rows[1].querySelector("img")?.getAttribute("src")).toBe(currentHomepageImage);
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(3);
  });

  it("does not spin on a null result or metadata identity changes during the 600 second negative-cache window", async () => {
    const call = vi.fn(async (command: string) => command === "resolve_radio_station_artwork" ? null : []);
    const { target, updateStations } = renderWithStationUpdates([
      { id: "station", name: "Station", streamUrl: "https://stream.example/one", homepageUrl: "https://radio.example/" },
    ], call);
    await settle();
    updateStations([{ id: "station", name: "Station", streamUrl: "https://stream.example/two", homepageUrl: "https://radio.example/" }]);
    await settle();
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(1);
    expect(target.querySelector(".radio-station-placeholder")).not.toBeNull();
  });

  it("does not apply an in-flight artwork result after the sidebar unmounts", async () => {
    const pending = deferred<string | null>();
    const call = vi.fn(async (command: string) => command === "resolve_radio_station_artwork" ? pending.promise : []);
    const target = render({ call, radioStations: [{ id: "station", name: "Station", homepageUrl: "https://radio.example/" }] });
    await settle();
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(1);
    destroy?.(); destroy = undefined;
    pending.resolve(recoveredImage);
    await settle();
    expect(target.querySelector(".radio-station-icon")).toBeNull();
    expect(target.querySelector(".radio-station-placeholder")).toBeNull();
  });

  it("does not resolve unsafe or malformed homepage URLs", async () => {
    const call = vi.fn(async (command: string) => command === "resolve_radio_station_artwork" ? recoveredImage : []);
    const target = render({ call, radioStations: [
      { id: "active", name: "Active URL", homepageUrl: "javascript:alert(1)" },
      { id: "credentials", name: "Credential URL", homepageUrl: "https://user:secret@radio.example/" },
    ] });
    await settle();
    expect(call.mock.calls.filter(([command]) => command === "resolve_radio_station_artwork")).toHaveLength(0);
  });

  it("filters radio and playlists together without unrelated sections burying matches", async () => {
    const target = render({ collections: [{id:"bg", name:"north", trackCount:13}], radioStations: [
      {id:"north", name:"South Radio", country:"Southland"}, {id:"bg-radio", name:"Harbor FM", country:"Northland"}
    ] });
    await settle();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter playlists by name or owner"]')!;
    filter.value = "north"; filter.dispatchEvent(new Event("input", {bubbles:true})); await settle();
    expect(target.textContent).toContain("north");
    expect(target.textContent).toContain("Harbor FM");
    expect(target.textContent).not.toContain("South Radio");
    filter.value = "south"; filter.dispatchEvent(new Event("input", {bubbles:true})); await settle();
    expect(target.textContent).toContain("South Radio");
    expect(target.textContent).not.toContain("Harbor FM");
    expect(target.querySelector(".built-in-playlists")?.textContent).not.toContain("north");
  });

  it("labels Spotify and YouTube navigation as Search playlists and keeps provider identity", async () => {
    const onSource = vi.fn();
    const target = render({ onSource }); await settle();
    for (const [id, name] of [["spotify", "Spotify"], ["youtube", "YouTube"]]) {
      const group = target.querySelector<HTMLDetailsElement>(`.source-heading.${id}`)!.parentElement as HTMLDetailsElement;
      const action = group.querySelector<HTMLButtonElement>(".browse-source")!;
      expect(action.getAttribute("aria-label")).toBe(`Search ${name} playlists`);
      expect(action.textContent).toContain("Search playlists");
      expect(action.textContent).not.toContain("Browse playlists");
      action.click();
      expect(onSource).toHaveBeenLastCalledWith(id);
    }
  });

  it("uses one folder header to open the browser and exposes the registered folder tree", async () => {
    const call = vi.fn(async (command: string) => command === "list_directory_browser_roots"
      ? [{ id: "folder-root", name: "Sample Music", path: "/sample" }]
      : { rootId: "folder-root", relativePath: "", directories: [] });
    const onSelectFolder = vi.fn();
    const onDirectoryBrowser = vi.fn();
    const target = render({ call, onSelectFolder, onDirectoryBrowser, selectedFolder: { rootId: "folder-root", relativePath: "" } });
    await settle();
    expect(target.querySelector(".folder-tree")?.getAttribute("aria-labelledby")).toBe("folder-tree-title");
    expect(target.querySelector('[role="treeitem"][aria-current="location"]')?.getAttribute("aria-label")).toBe("Sample Music");
    target.querySelector<HTMLButtonElement>('button[aria-label="Folders"]')!.click();
    expect(onDirectoryBrowser).toHaveBeenCalledTimes(1);
    expect(target.querySelector(".library-primary [aria-label='Folders']")).toBeNull();
    expect(target.querySelectorAll('button[aria-label="Folders"]')).toHaveLength(1);
  });

  it("uses one Playlists heading while keeping custom sections and source groups", async () => {
    const target = render({
      collections: [
        { id: "custom-1", name: "Road Mix", trackCount: 8 },
        { id: "spotify-1", name: "Imported Mix", trackCount: 3, sourceProvider: "spotify" },
      ],
      sections: [{ id: "custom", name: "Personal" }],
      assignments: { "custom-1": "custom" },
    });
    await settle();

    expect(target.querySelector(".playlist-heading")?.textContent).toContain("Playlists");
    expect(target.textContent).not.toContain("My playlists");
    expect(target.querySelector(".playlist-sections [aria-label='Create playlist section']")).not.toBeNull();
    expect(target.querySelector(".playlist-sections .section-name")?.textContent).toBe("Personal");
    expect(target.querySelector(".source-heading.spotify")).not.toBeNull();
    expect(target.textContent).toContain("Imported Mix");
  });

  it("keeps Downloads in the playlist list and places icon-only Settings beside the brand", async () => {
    const onPlaylist = vi.fn();
    const onDownloads = vi.fn();
    const onSettings = vi.fn();
    const target = render({ view: "settings", collections: [{ id: "00000000-0000-4000-8000-000000000001", name: "Downloads", trackCount: 5 }], onPlaylist, onDownloads, onSettings, activeJobs: 2 });
    await settle();
    expect(target.querySelector(".library-footer")).toBeNull();
    const settings = target.querySelector<HTMLButtonElement>(".library-topbar button[aria-label='Settings']")!;
    expect(settings).not.toBeNull();
    expect(settings.title).toBe("Settings");
    expect(settings.classList.contains("active")).toBe(true);
    expect(settings.querySelector("svg, span")?.getAttribute("aria-hidden")).toBe("true");
    expect(target.querySelector(".sidebar-scroll-end")).toBeNull();
    settings.click();
    expect(onSettings).toHaveBeenCalledTimes(1);
    const downloads = [...target.querySelectorAll<HTMLButtonElement>(".built-in-playlists .playlist-card")]
      .find((button) => button.textContent?.includes("Downloads"))!;
    expect(downloads).toBeDefined();
    expect(downloads.querySelector(".jobs-count")?.textContent).toBe("2");
    expect(downloads.querySelector(".jobs-count")?.getAttribute("aria-label")).toBe("2 active download jobs");
    downloads.click();
    expect(onPlaylist).toHaveBeenCalledWith("00000000-0000-4000-8000-000000000001");
    expect(onDownloads).not.toHaveBeenCalled();
  });

  it("keeps header Settings available in compact mode and closes the drawer after navigation", async () => {
    const onSettings = vi.fn();
    const target = render({ compact: true, onSettings });
    await settle();
    const sidebar = target.querySelector<HTMLElement>(".library-sidebar")!;
    const settings = target.querySelector<HTMLButtonElement>(".header-settings")!;
    expect(settings.getAttribute("aria-label")).toBe("Settings");
    expect(settings.title).toBe("Settings");
    target.querySelector<HTMLButtonElement>(".rail-toggle")!.click();
    await settle();
    expect(sidebar.classList.contains("drawer-open")).toBe(true);
    settings.click();
    await settle();
    expect(onSettings).toHaveBeenCalledTimes(1);
    expect(sidebar.classList.contains("drawer-open")).toBe(false);
  });

  it("highlights Downloads while viewing the full jobs page even when no collection is selected", async () => {
    const target = render({
      view: "downloads",
      activeCollectionId: "",
      activeJobs: 1,
      collections: [{ id: "00000000-0000-4000-8000-000000000001", name: "Downloads", trackCount: 3 }],
    });
    await settle();
    const downloads = [...target.querySelectorAll<HTMLButtonElement>(".built-in-playlists .playlist-card")]
      .find((button) => button.querySelector("strong")?.textContent === "Downloads");
    expect(downloads?.classList.contains("active")).toBe(true);
    expect(downloads?.querySelector(".jobs-count")?.textContent).toBe("1");
  });

  it("keeps History, the bound Favorites playlist, and Downloads above ordinary playlists without duplicates", async () => {
    const onPlaylist = vi.fn();
    const target = render({
      favoritesPlaylistId: "favorites-bound",
      playlistNames: { "favorites-bound": "My Liked Collection" },
      collections: [
        { id: "ordinary", name: "Road Mix", trackCount: 4 },
        { id: "favorites-bound", name: "Old favorites name", trackCount: 9, sourceProvider: "spotify" },
        { id: "00000000-0000-4000-8000-000000000001", name: "Downloads", trackCount: 2 },
      ],
      browserImports: [
        { id: "fav-import", provider: "spotify", title: "Remote Favorite Alias", collectionId: "favorites-bound", sourceUrl: "https://example.test/favorites" },
      ],
      sections: [{ id: "sets", name: "Sets" }],
      assignments: { "favorites-bound": "sets" },
      onPlaylist,
    });
    await settle();

    const cards = [...target.querySelectorAll<HTMLButtonElement>(".built-in-playlists .playlist-card")];
    const names = cards.map((button) => button.querySelector("strong")?.textContent?.trim());
    expect(names).toEqual(["History", "My Liked Collection", "Downloads", "Road Mix"]);
    expect([...target.querySelectorAll<HTMLButtonElement>(".playlist-card")]
      .filter((button) => button.textContent?.includes("My Liked Collection"))).toHaveLength(1);
    expect(target.querySelectorAll(".playlist-sections .collection-card")).toHaveLength(0);
    expect(target.querySelectorAll(".source-groups .imported-card")).toHaveLength(0);

    cards[1]!.click();
    expect(onPlaylist).toHaveBeenCalledWith("favorites-bound");
  });

  it("keeps the sidebar filter in a sticky toolbar within the sources scroll area", async () => {
    const target = render({ collections: [{ id: "mix", name: "Night Drive", trackCount: 4 }] });
    await settle();
    const scrollArea = target.querySelector("#library-sidebar-content");
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter playlists by name or owner"]')!;
    expect(filter.closest(".sidebar-tools.sticky-toolbar")).toBe(scrollArea?.firstElementChild);
    expect(filter.closest(".list-header")).not.toBeNull();
    expect(filter.closest("details")).toBeNull();
    filter.value = "night";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelector(".built-in-playlists")?.textContent).toContain("Night Drive");
  });

  it("shows permanent Shazam, Last.fm, and Bandcamp groups with the right browse actions", async () => {
    const onSource = vi.fn();
    const target = render({ onSource });
    await settle();
    for (const provider of ["beatport", "traxsource", "spotify", "shazam", "lastfm", "bandcamp", "local"]) {
      expect(target.querySelector(`.source-heading.${provider}`), `${provider} source group`).not.toBeNull();
    }
    for (const [provider, label] of [["shazam", "Shazam"], ["lastfm", "Last.fm"], ["bandcamp", "Bandcamp"]]) {
      const logo = target.querySelector<HTMLImageElement>(`.source-mark.${provider} img`);
      expect(logo, `${provider} provider artwork`).not.toBeNull();
      expect(logo?.getAttribute("src")).toBeTruthy();
      expect(logo?.parentElement?.getAttribute("title")).toBe(label);
    }
    for (const provider of ["shazam", "lastfm", "bandcamp"]) {
      const group = target.querySelector<HTMLDetailsElement>(`.source-heading.${provider}`)!.parentElement as HTMLDetailsElement;
      group.querySelector("summary")!.click();
      await settle();
      const action = group.querySelector<HTMLButtonElement>(".browse-source")!;
      expect(action.getAttribute("aria-label")).toBe(`Browse ${provider === "lastfm" ? "Last.fm" : provider[0]!.toUpperCase() + provider.slice(1)} ${provider === "bandcamp" ? "music" : "charts"}`);
      expect(action.textContent).toContain(provider === "bandcamp" ? "Browse music" : "Browse charts");
      action.click();
      expect(onSource).toHaveBeenLastCalledWith(provider);
    }
  });

  it("keeps new provider browse actions reachable in the narrow drawer and closes it after selection", async () => {
    const onSource = vi.fn();
    const target = render({ width: 160, compact: true, onSource });
    await settle();
    target.querySelector<HTMLButtonElement>('[aria-label="Expand library menu"]')!.click();
    await settle();
    expect(target.querySelector(".library-sidebar")?.classList.contains("drawer-open")).toBe(true);
    const group = target.querySelector<HTMLDetailsElement>(".source-heading.shazam")!.parentElement as HTMLDetailsElement;
    group.querySelector("summary")!.click();
    group.querySelector<HTMLButtonElement>('[aria-label="Browse Shazam charts"]')!.click();
    await settle();
    expect(onSource).toHaveBeenCalledWith("shazam");
    expect(target.querySelector(".library-sidebar")?.classList.contains("drawer-open")).toBe(false);
  });

  it("exposes an accessible expandable library drawer in compact split-panel mode", async () => {
    const target = render({ compact: true, width: 240, collections: [{ id:"mix", name:"Night Drive", trackCount:4 }] });
    await settle();
    const sidebar = target.querySelector(".library-sidebar")!;
    const toggle = target.querySelector<HTMLButtonElement>('[aria-label="Expand library menu"]')!;
    expect(sidebar.classList.contains("compact")).toBe(true);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-controls")).toBe("library-sidebar-content");
    toggle.click();
    await settle();
    expect(target.querySelector<HTMLButtonElement>('[aria-label="Close library menu"]')?.getAttribute("aria-expanded")).toBe("true");
    expect(sidebar.classList.contains("drawer-open")).toBe(true);
    expect(target.querySelector("#library-sidebar-content")?.textContent).toContain("Night Drive");
  });

  it("filters playlist names throughout the left pane and scopes account rows to names or owners", async () => {
    const target = render({
      collections: [
        { id: "mix", name: "Night Drive", trackCount: 4 },
        { id: "spotify-import", name: "Imported Mix", trackCount: 2, sourceProvider: "spotify" },
      ],
      showAccountPlaylists: { spotify: true },
      call: vi.fn(async () => ({ items: [
        { id: "remote-one", title: "Sunrise Set", url: "https://open.spotify.com/playlist/a", ownerName: "DJ North" },
        { id: "remote-two", title: "Late Night", url: "https://open.spotify.com/playlist/b", ownerName: "Guest" },
      ], nextCursor: "spotify-next" })),
    });
    await settle();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter playlists by name or owner"]')!;
    filter.value = "north";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.textContent).toContain("DJ North");
    expect(target.textContent).not.toContain("Night Drive");
    expect(target.textContent).not.toContain("Late Night");
    expect(target.textContent).not.toContain("Imported Mix");
    expect(target.querySelector(".account-playlists .load-more")?.textContent).toContain("Load more");
  });

  it("filters loaded collection owners while preserving custom and provider groups", async () => {
    const target = render({
      collections: [
        {id:"section-owned",name:"Section Mix",trackCount:2,ownerName:"DJ North",ownerId:"north-id"},
        {id:"source-owned",name:"Provider Mix",trackCount:3,sourceProvider:"spotify",ownerName:"DJ North",ownerId:"north-id"},
        {id:"other-owned",name:"Other Mix",trackCount:1,ownerName:"DJ South"},
      ],
      sections:[{id:"sets",name:"Sets"}], assignments:{"section-owned":"sets"},
    });
    await settle();
    const filter=target.querySelector<HTMLInputElement>('[aria-label="Filter playlists by name or owner"]')!;
    for (const query of ["DJ NORTH", "north-id"]) {
      filter.value=query; filter.dispatchEvent(new Event("input",{bubbles:true})); await settle();
      expect(target.querySelector(".playlist-section")?.textContent).toContain("Section Mix");
      expect(target.querySelector(".source-heading.spotify")?.closest("details")?.textContent).toContain("Provider Mix");
      expect(target.textContent).not.toContain("Other Mix");
    }
  });

  it("filters assigned playlists and browser imports without showing stale empty messages", async () => {
    const target = render({
      collections: [
        { id: "section-match", name: "After Dark Local", trackCount: 4 },
        { id: "section-miss", name: "Morning Local", trackCount: 2 },
        { id: "spotify-import", name: "Stored Imported Mix", trackCount: 3, sourceProvider: "spotify" },
        { id: "youtube-import", name: "Morning YouTube Mix", trackCount: 2, sourceProvider: "youtube" },
      ],
      sections: [{ id: "live", name: "Live Sets" }, { id: "archive", name: "Archive" }],
      assignments: { "section-match": "live", "section-miss": "archive" },
      showAccountPlaylists: { spotify: true },
      call: vi.fn(async () => ({ items: [
        { id: "remote-unrelated", title: "Unrelated Account Mix", url: "https://open.spotify.com/playlist/unrelated", ownerName: "DJ Elsewhere" },
      ], nextCursor: "remote-next" })),
      browserImports: [
        { id: "import-match", provider: "spotify", title: "After Dark Playlist", collectionId: "spotify-import", sourceUrl: "https://open.spotify.com/playlist/after-dark" },
        { id: "import-miss", provider: "spotify", title: "Morning Playlist", collectionId: "spotify-other", sourceUrl: "https://open.spotify.com/playlist/morning" },
      ],
    });
    await settle();
    const filter = target.querySelector<HTMLInputElement>('[aria-label="Filter playlists by name or owner"]')!;
    filter.value = "after dark";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();

    expect(target.querySelector(".source-heading.spotify .source-name")?.textContent).toBe("Spotify");
    expect(target.querySelector(".account-playlists")?.getAttribute("aria-label")).toBe("Spotify playlists");
    expect(target.querySelector(".account-playlists .scope-label")?.textContent).toBe("Loaded results");
    expect(target.textContent).toContain("After Dark Local");
    expect(target.textContent).toContain("After Dark Playlist");
    expect(target.textContent).not.toContain("Morning Local");
    expect(target.textContent).not.toContain("Morning Playlist");
    expect(target.querySelector(".playlist-section .empty-section")?.textContent).toBe("No matching playlists in this section.");
    expect(target.textContent).not.toContain("Drop a playlist here or create one.");
    expect(target.textContent).not.toContain("No playlists yet");
    expect(target.textContent).toContain("No imported playlists match this filter.");
    expect(target.querySelector('[aria-label="Create playlist section"]')).not.toBeNull();

    filter.value = "no loaded match";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(target.querySelector(".account-playlists .hint")?.textContent).toContain("No loaded playlists match this filter.");
    expect(target.querySelector(".account-playlists .load-more")?.textContent).toContain("Load more");
  });
});

describe("online sources in the sidebar", () => {
  const groupIn = (target: Element, id: string) => target.querySelector(`.source-heading.${id}`)?.closest(".more-sources") ? "more" : "main";
  it("keeps online sources under More sources until an import or sign-in", async () => {
    const target = render(); await settle();
    for (const id of ["beatport", "traxsource", "spotify", "youtube"]) expect(groupIn(target, id), id).toBe("more");
    expect(groupIn(target, "local")).toBe("main");
    expect(target.querySelector<HTMLDetailsElement>(".more-sources")!.open).toBe(false);
  });
  it("shows a source once it has imports or the user is signed in", async () => {
    const target = render({
      signedInSources: ["spotify"],
      collections: [{ id: "bp", name: "Top 100", trackCount: 3 }],
      browserImports: [{ id: "i1", provider: "beatport", title: "Top 100", collectionId: "bp", sourceUrl: "https://www.beatport.com/top-100" }],
    });
    await settle();
    expect(groupIn(target, "spotify")).toBe("main");
    expect(groupIn(target, "beatport")).toBe("main");
    expect(groupIn(target, "youtube")).toBe("more");
  });
});

describe("LibrarySidebar with very many playlists", () => {
  const many = Array.from({ length: 300 }, (_, i) => ({ id: `p${i}`, name: `Mix ${String(i).padStart(3, "0")}`, trackCount: i + 1 }));
  const rows = (target: HTMLElement) => [...target.querySelectorAll<HTMLButtonElement>(".collection-card strong")].map(node => node.textContent!.trim()).filter(name => name.startsWith("Mix "));
  const nextFrame = () => new Promise(resolve => requestAnimationFrame(() => resolve(undefined)));
  // jsdom lays nothing out: say that the list moves up as its panel scrolls.
  beforeEach(() => {
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      const top = this.classList.contains("virtual-results") ? -(this.closest(".library-scroll")?.scrollTop ?? 0) : 0;
      return { top, bottom: top, left: 0, right: 0, width: 0, height: 0, x: 0, y: top, toJSON: () => ({}) } as DOMRect;
    });
  });

  it("draws every row of a short list", async () => {
    const target = render({ collections: many.slice(0, 60) });
    await settle();
    expect(rows(target)).toHaveLength(60);
  });

  it("draws the rows near the visible part, and the rest on scrolling", async () => {
    const onPlaylist = vi.fn();
    const target = render({ collections: many, activeCollectionId: "p250", onPlaylist });
    await settle(); await nextFrame(); await tick();
    expect(rows(target)[0]).toBe("Mix 000");
    expect(rows(target).length).toBeLessThan(40);
    const scroller = target.querySelector<HTMLElement>(".library-scroll")!;
    scroller.scrollTop = 250 * 49;
    scroller.dispatchEvent(new Event("scroll"));
    await nextFrame(); await tick();
    expect(rows(target)).toContain("Mix 250");
    // Read in list order, as a screen reader would.
    expect(rows(target)).toEqual([...rows(target)].sort());
    expect(rows(target)).not.toContain("Mix 000");
    expect(target.querySelector(".collection-card.active strong")!.textContent).toBe("Mix 250");
    const card = target.querySelector<HTMLButtonElement>(".collection-card.active")!;
    expect(card.textContent).toContain("251 tracks");
    expect(card.draggable).toBe(true);
    // A screen reader is told the whole length and where each drawn row stands.
    const entry = card.closest('[role="listitem"]')!;
    expect([entry.getAttribute("aria-setsize"), entry.getAttribute("aria-posinset")]).toEqual(["300", "251"]);
    expect(entry.closest('[role="list"]')!.getAttribute("aria-label")).toBe("Your playlists");
    const setData = vi.fn();
    const drag = new Event("dragstart", { bubbles: true });
    Object.defineProperty(drag, "dataTransfer", { value: { setData, types: [], effectAllowed: "" } });
    card.dispatchEvent(drag);
    expect(setData).toHaveBeenCalledWith(expect.any(String), "p250");
    card.click();
    expect(onPlaylist).toHaveBeenCalledWith("p250");
  });

  it("carries keyboard focus past the last drawn row", async () => {
    const target = render({ collections: many });
    await settle(); await nextFrame(); await tick();
    const scroller = target.querySelector<HTMLElement>(".library-scroll")!;
    scroller.scrollTop = 0;
    scroller.dispatchEvent(new Event("scroll"));
    await nextFrame(); await tick();
    const drawn = rows(target);
    const next = Number(drawn[drawn.length - 1]!.slice(4)) + 1;
    const cards = [...target.querySelectorAll<HTMLButtonElement>(".virtual-results .collection-card")];
    const last = cards[cards.length - 1]!;
    last.focus();
    last.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    await settle(); await nextFrame(); await tick();
    expect(document.activeElement!.querySelector("strong")!.textContent!.trim()).toBe(`Mix ${String(next).padStart(3, "0")}`);
  });

  it("carries keyboard focus back past the first drawn row", async () => {
    const target = render({ collections: many });
    await settle(); await nextFrame(); await tick();
    const scroller = target.querySelector<HTMLElement>(".library-scroll")!;
    scroller.scrollTop = 150 * 49;
    scroller.dispatchEvent(new Event("scroll"));
    await nextFrame(); await tick();
    const drawn = rows(target);
    const previous = Number(drawn[0]!.slice(4)) - 1;
    const first = target.querySelector<HTMLButtonElement>(".virtual-results .collection-card")!;
    first.focus();
    first.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true }));
    await settle(); await nextFrame(); await tick();
    expect(document.activeElement!.querySelector("strong")!.textContent!.trim()).toBe(`Mix ${String(previous).padStart(3, "0")}`);
  });

  it("filters the whole list, not only the drawn rows", async () => {
    const target = render({ collections: many });
    await settle();
    const filter = target.querySelector<HTMLInputElement>('input[placeholder^="Filter"]')!;
    filter.value = "Mix 299";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(rows(target)).toEqual(["Mix 299"]);
  });
});
