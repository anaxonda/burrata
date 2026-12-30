// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let web = false;
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: false, web }),
  playable: (url: string) => url,
  desktop: () => false,
  call: async (command: string, args?: Record<string, unknown>) => {
    // Outside a browser transport the party helper wraps the tool's arguments.
    const inner = (command === "party_control" ? args : args?.arguments ?? {}) as Record<string, unknown>;
    calls.push({ command, args: inner });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(inner);
  },
}));
const signStream = vi.fn(async () => ({info:{beatKey:"ticket"}}));
vi.mock("./lib/transport", () => ({ transport: () => ({ signStream, assetUrl: (key: string) => `/asset/${key}`, capabilities: () => ({ web }) }) }));
import PartyGuest from "./PartyGuest.svelte";
import { chooseSort } from "./test-list-controls";
import { pushLayer } from "./lib/back-stack";
import { answerConfirm, confirmDialog } from "./lib/confirm.svelte";

let destroy: (() => void) | undefined;
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.setAttribute("open", ""); } });
});
afterEach(() => { web = false; destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; vi.unstubAllGlobals(); });
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(PartyGuest, { target, props: { intervalMs: 60_000, ...props } });
  destroy = () => unmount(instance);
  return target;
}

const track = (id: string, title: string) => ({ id, title, artist: "Band" });
const base = {
  active: true,
  settings: { allowPlayNext: false, skipMode: "vote", voteThreshold: 3, queueLimit: 3, rateLimitSeconds: 20, explicitFilter: false },
  nowPlaying: { entryId: "e0", track: track("n", "Now Song"), addedBy: "Bob" },
  queue: [{ entryId: "e1", track: track("q", "Queued Song"), addedBy: "Ann", own: true }],
  queueTotal: 1,
  skip: { mode: "vote", votes: 1, needed: 3 },
  you: { name: "Ann", queued: 2, limit: 3, nextAddInSeconds: 0, canAdd: true, reason: null, votedToSkip: false },
};

/** Open a bottom tab (0 Search, 1 Queue, 2 Now Playing). */
async function openTab(target: HTMLElement, at: number) { target.querySelectorAll<HTMLButtonElement>(".tabs button")[at]!.click(); await settle(); }
const NOW = 2;
const by = (target: HTMLElement, id: string) => target.querySelector<HTMLElement>(`[data-testid=${id}]`);

const row = (id: string, title: string, sourceId: string) => ({ id: `${sourceId}:${id}`, kind: "track", sourceId, title, track: { id, title, artist: "Band", provider: sourceId, providerId: id, durationSeconds: 200 } });
/** Type a query into the shared search and submit it. */
async function search(target: HTMLElement, text: string) {
  const input = target.querySelector<HTMLInputElement>('input[aria-label="Search music"]')!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  target.querySelector("form.search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  await settle();
}
const titles = (target: HTMLElement) => [...target.querySelectorAll(".result-row .track-title")].map((n) => n.textContent?.replace(/^Play /, ""));
async function openRowMenu(title: string) {
  document.querySelector<HTMLButtonElement>(`button[aria-label="Actions for ${title}"]`)!.click();
  await settle();
  return [...document.querySelectorAll(".track-menu button")].map((b) => b.textContent?.trim()).filter((t) => t !== "×");
}

describe("PartyGuest", () => {
  it.each([false,true])("only leases beats for a visible party song with permission %s",async beats=>{
    signStream.mockClear();
    handlers={get_party_state:()=>({...base,settings:{...base.settings,beats}}),get_stream_beats:()=>({done:true})};
    const target=render();
    await settle();
    expect(signStream).not.toHaveBeenCalled();
    await openTab(target,NOW);
    expect(signStream).toHaveBeenCalledTimes(beats ? 1 : 0);
    expect(calls.some(c=>c.command==="get_stream_beats" && c.args?.key==="ticket")).toBe(beats);
  });
  it("uses live party grants over the older settings and skip fields", async () => {
    handlers = { get_party_state: () => ({ ...base, capabilities: { version: 1, sources: ["deezer"], pause: true, skip: "off" } }) };
    const target = render();
    await settle();
    await openTab(target, NOW);
    expect(target.querySelector('[aria-label="Pause"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="Vote to skip"]')).toBeNull();
  });
  it("never claims a song from the display name", async () => {
    handlers = { get_party_state: () => ({ ...base, queue: [{ ...base.queue[0], own: false }] }) };
    const target = render();
    await settle();
    await openTab(target, 1);
    expect(target.querySelector(".queue-row.own")).toBeNull();
  });
  it("mounts shared search when HTTP lacks crypto.randomUUID", async () => {
    vi.stubGlobal("crypto", {
      getRandomValues(bytes: Uint8Array) {
        bytes.fill(0x35);
        return bytes;
      },
    });
    handlers = { get_party_state: () => base };
    const target = render();
    await settle();
    expect(target.querySelector('[data-testid="party-search-panel"]')).not.toBeNull();
    expect(target.querySelector('input[aria-label="Search music"]')).not.toBeNull();
  });

  it("shows now playing, the queue with who added each track, and the visible limits", async () => {
    handlers = { get_party_state: () => base };
    const target = render({ name: "Ann" });
    await settle();
    await openTab(target, NOW);
    expect(target.querySelector(".now-playing-view h1")!.textContent).toBe("Now Song");
    expect(target.querySelector("[data-testid=party-queued]")!.textContent).toBe("2 of 3 queued");
    expect(target.querySelector("[data-testid=party-added-by]")!.textContent).toBe("added by Ann");
    expect(target.querySelector("[data-testid=party-votes]")!.textContent).toBe("1 of 3 want to skip");
    expect(target.querySelector("[data-testid=party-wait]")).toBeNull();
    expect(target.textContent).not.toContain("Settings");
  });

  it.each([false, true])("confirms a rename only after saving it (offline: %s)", async offline => {
    handlers = { get_party_state: () => base, party_rename_self: (args) => ({ name: String(args?.name).slice(0, 24) }) };
    const target = render({ name: "Ann" });
    await settle();
    const who = target.querySelector<HTMLButtonElement>('[data-testid="party-who"]')!;
    expect(who.textContent).toBe("Ann");
    who.click();
    await settle();
    const input = target.querySelector<HTMLInputElement>('[data-testid="party-who-form"] input')!;
    if (offline) {
      handlers.get_party_state = () => { throw new Error("Offline"); };
      window.dispatchEvent(new Event("focus"));
      await settle();
    }
    input.value = "Annie";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form.who-edit")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    if (offline) {
      expect(calls.some(c => c.command === "party_rename_self")).toBe(false);
      expect(by(target, "party-notice")?.textContent).toBe("Could not change your name.");
      expect(by(target, "party-who-form")).not.toBeNull();
      return;
    }
    expect(calls.find((c) => c.command === "party_rename_self")?.args).toEqual({ name: "Annie" });
    expect(localStorage.getItem("burrata.party.name") ?? sessionStorage.getItem("burrata.party.name")).toBe("Annie");
    expect(target.querySelector('[data-testid="party-who-form"]')).toBeNull();
  });

  it("counts only the upcoming tracks in Up next", async () => {
    handlers = { get_party_state: () => ({ ...base, queue: base.queue, queueTotal: 1 }) };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=party-up-next-count]")!.textContent).toBe("(1)");
    expect(target.querySelectorAll("[data-testid=party-queue] li").length).toBe(1);
  });

  it.each(["party-mini-skip", "party-skip"])("counts a delegated host's vote from %s without dropping the song", async id => {
    handlers = {
      get_party_state: () => ({ ...base, capabilities: { version: 1, manageParty: true, skip: "vote", sources: [] },
        skip: { mode: "vote", votes: 0, needed: 3 } }),
      party_vote_skip: () => ({ skipped: false, votes: 1, needed: 3 }),
      party_control: () => ({ partyId: "p", revision: 1 }),
    };
    const target = render();
    await settle();
    if (id === "party-skip") await openTab(target, NOW);
    const button = by(target, id)!;
    expect(button.getAttribute("aria-label")).toBe("Vote to skip");
    button.click();
    await settle();
    expect(calls.filter(c => c.command === "party_vote_skip")).toHaveLength(1);
    expect(calls.some(c => c.command === "party_control" && c.args?.action === "drop")).toBe(false);
    expect(by(target, "party-notice")?.textContent).toBe("Vote counted");
  });

  it("votes to skip and shows server errors from the limits", async () => {
    handlers = {
      get_party_state: () => base,
      party_vote_skip: () => ({ skipped: false, votes: 2, needed: 3 }),
    };
    const target = render();
    await settle();
    await openTab(target, NOW);
    target.querySelector<HTMLButtonElement>("[data-testid=party-skip]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_vote_skip")).toBe(true);
    expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("Vote counted");
  });

  it("offers pause only when the host allows everyone, and shows Host and who paused", async () => {
    let state: Record<string, unknown> = { ...base, queue: [{ entryId: "e1", track: track("q", "Queued Song"), addedBy: "Host" }] };
    handlers = { get_party_state: () => state, party_set_paused: () => ({ paused: true, by: "Ann" }) };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=party-pause]")).toBeNull();
    target.querySelectorAll<HTMLButtonElement>(".tabs button")[1]!.click();
    await settle();
    expect(target.textContent).toContain("added by Host");
    state = { ...base, settings: { ...base.settings, pauseControl: "everyone" } };
    handlers.get_party_state = () => state;
    const second = render();
    await settle();
    await openTab(second, NOW);
    const button = second.querySelector<HTMLButtonElement>("[data-testid=party-pause]")!;
    expect(button.textContent?.trim()).toBe("Pause");
    button.click();
    await settle();
    expect(calls.find((c) => c.command === "party_set_paused")!.args).toEqual({ paused: true });
    state = { ...base, status: "paused", settings: { ...base.settings, pauseControl: "everyone" }, nowPlaying: { ...base.nowPlaying, paused: true, pausedBy: "Ann" } };
    second.querySelector<HTMLButtonElement>("[data-testid=party-pause]")!.click();
    await settle();
    expect(second.querySelector("[data-testid=party-paused-by]")!.textContent).toBe("Paused by Ann");
    expect(second.querySelector("[data-testid=party-pause]")!.textContent?.trim()).toBe("Resume");
  });

  it("hides the skip button when the host turned skipping off", async () => {
    handlers = { get_party_state: () => ({ ...base, skip: { mode: "off", votes: 0, needed: 2 } }) };
    const target = render();
    await settle();
    await openTab(target, NOW);
    expect(target.querySelector("[data-testid=party-skip]")).toBeNull();
  });

  it("has Search, Queue and Now Playing tabs and highlights the guest's own queued tracks", async () => {
    handlers = { get_party_state: () => base };
    const target = render({ name: "Ann" });
    await settle();
    const tabs = [...target.querySelectorAll(".tabs button")].map((b) => b.textContent);
    expect(tabs).toEqual(["Search", "Queue", "Now Playing"]);
    expect(target.querySelector('[aria-label="Page options"], .library-browser')).toBeNull();
    target.querySelectorAll<HTMLButtonElement>(".tabs button")[1]!.click();
    await settle();
    expect(target.querySelector<HTMLElement>('[aria-label="Queue"]')!.hidden).toBe(false);
    expect(target.querySelector<HTMLElement>('[aria-label="Search"]')!.hidden).toBe(true);
    expect(target.querySelector(".queue-row.own")).not.toBeNull();
    expect(target.querySelector("[data-testid=party-queue] button, [data-testid=party-queue] [draggable]")).toBeNull();
  });

  it("suggests public artists and searches tracks when a party guest taps a suggestion", async () => {
    handlers = {
      get_party_state: () => base,
      catalog_artist_suggestions: args => {
        if (args?.provider === "musicbrainz") throw new Error("OPERATION_FAILED");
        return args?.provider === "deezer" ? [{ artist: { provider: "deezer", id: "1" }, name: "Fixture Band" }] : [];
      },
      search_source: args => {
        const source = (args!.sourceIds as string[])[0]!;
        const song = row(source, "Fixture Song", source);
        return { complete: true, results: ["deezer", "youtube-music"].includes(source)
          ? [{ ...song, track: { ...song.track, isrc: "USABC1234567" } }] : [] };
      },
    };
    const target = render({ name: "Ann" });
    await settle();
    const input = target.querySelector<HTMLInputElement>('[aria-label="Search music"]')!;
    input.focus();
    input.value = "fix";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(target.querySelector("#artist-search-suggestions")?.textContent).toContain("Fixture Band"));
    expect(calls.filter(c => c.command !== "get_party_state").map(c => c.args?.provider)).toEqual(
      ["monochrome", "deezer", "youtube-music", "bandcamp", "musicbrainz"]);
    target.querySelector<HTMLButtonElement>("#artist-search-suggestions button")!.click();
    await settle();
    const searched = calls.filter(c => c.command === "search_source" && c.args?.query === "Fixture Band");
    expect(searched.flatMap(c => c.args!.sourceIds as string[])).toEqual(expect.arrayContaining(["deezer", "youtube-music"]));
    expect(target.querySelectorAll(".compact-track")).toHaveLength(1);
    expect(target.querySelector(".track-title")?.textContent).toContain("Fixture Song");
  });

  it("runs the shared search per source, so the first source's results show before the slow ones answer", async () => {
    const slow = { resolve: (_page: unknown) => {} };
    handlers = {
      get_party_state: () => base,
      search_source: (args) => {
        const id = (args!.sourceIds as string[])[0];
        if (id === "youtube") return new Promise((resolve) => { slow.resolve = resolve; });
        return { sourceId: id, complete: true, results: [row("m1", "Fast Song", id)] };
      },
    };
    const target = render({ name: "Ann" });
    await settle();
    await search(target, "song");
    // Fast sources are on screen while YouTube is still searching.
    expect(titles(target)).toContain("Fast Song");
    expect(target.textContent).toContain("Searching");
    slow.resolve({ sourceId: "youtube", complete: true, results: [row("y1", "Slow Song", "youtube")] });
    await settle();
    expect(titles(target)).toEqual(expect.arrayContaining(["Fast Song", "Slow Song"]));
    // Each call is one source and a track search, through the one search tool; nothing else is called.
    const searches = calls.filter((c) => c.command === "search_source");
    expect(searches.every((c) => (c.args!.sourceIds as string[]).length === 1 && (c.args!.kinds as string[]).join() === "track")).toBe(true);
    const sourceIds = searches.map((c) => (c.args!.sourceIds as string[])[0]);
    expect(sourceIds).not.toContain("soulseek");
    expect(sourceIds).not.toContain("spotify");
    expect(sourceIds).not.toContain("library");
    expect(calls.map((c) => c.command).filter((c) => !["get_party_state", "search_source"].includes(c))).toEqual([]);
  });

  it("offers only the queue actions on a result, and adds with party_add_to_queue", async () => {
    handlers = {
      get_party_state: () => ({ ...base, settings: { ...base.settings, allowPlayNext: true } }),
      search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("d1", "Found", "deezer")] : [] }),
      party_add_to_queue: () => ({ added: true }),
    };
    const target = render({ name: "Ann" });
    await settle();
    await search(target, "found");
    expect(target.querySelector(".result-row button.icon-action")).toBeNull();
    const menu = await openRowMenu("Found");
    expect(menu).toEqual(["Play next", "Add to queue"]);
    [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find((b) => b.textContent?.includes("Add to queue"))!.click();
    await settle();
    expect(calls.find((c) => c.command === "party_add_to_queue")!.args).toEqual({ trackId: "d1" });
    await openRowMenu("Found");
    [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find((b) => b.textContent?.includes("Play next"))!.click();
    await settle();
    expect(calls.filter((c) => c.command === "party_add_to_queue").slice(-1)[0]!.args).toEqual({ trackId: "d1", playNext: true });
  });

  it("omits Play next unless the host allows it, and says why an add is held back", async () => {
    handlers = {
      get_party_state: () => ({ ...base, you: { ...base.you, nextAddInSeconds: 12 } }),
      search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("d1", "Found", "deezer")] : [] }),
    };
    const target = render({ name: "Ann" });
    await settle();
    await search(target, "found");
    expect(target.querySelector("[data-testid=party-blocked]")!.textContent).toBe("You can add again in 12 s");
    expect(await openRowMenu("Found")).toEqual(["Add to queue"]);
    [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find((b) => b.textContent?.includes("Add to queue"))!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_add_to_queue")).toBe(false);
    expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("You can add again in 12 s");
  });

  it("asks inside the page, where its colours and buttons are defined", async () => {
    handlers = { get_party_state: () => base };
    const target = render();
    await settle();
    const answer = confirmDialog("They leave now.", { title: "Block Ben?" });
    await settle();
    const dialog = [...target.querySelectorAll("dialog")].find((d) => d.textContent?.includes("Block Ben?"));
    expect(dialog?.closest(".party-guest")).toBeTruthy();
    answerConfirm(false);
    expect(await answer).toBe(false);
  });

  it("the Added confirmation disappears after a few seconds", async () => {
    vi.useFakeTimers();
    try {
      handlers = {
        get_party_state: () => base,
        search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("a", "Found", "deezer")] : [] }),
        party_add_to_queue: () => ({ added: true }),
      };
      const target = render();
      await vi.advanceTimersByTimeAsync(10);
      const input = target.querySelector<HTMLInputElement>('input[aria-label="Search music"]')!;
      input.value = "found";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector("form.search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(50);
      document.querySelector<HTMLButtonElement>('button[aria-label="Actions for Found"]')!.click();
      await vi.advanceTimersByTimeAsync(10);
      [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find((b) => b.textContent?.includes("Add to queue"))!.click();
      await vi.advanceTimersByTimeAsync(10);
      expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("Added Found");
      await vi.advanceTimersByTimeAsync(5000);
      expect(target.querySelector("[data-testid=party-notice]")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("an add error names the song, fades after a few seconds and does not follow to another tab", async () => {
    vi.useFakeTimers();
    try {
      handlers = {
        get_party_state: () => base,
        search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("a", "Found", "deezer")] : [] }),
        party_add_to_queue: () => { throw new Error("That track is not available"); },
      };
      const target = render();
      await vi.advanceTimersByTimeAsync(10);
      const input = target.querySelector<HTMLInputElement>('input[aria-label="Search music"]')!;
      input.value = "found";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector("form.search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(50);
      const add = async () => {
        document.querySelector<HTMLButtonElement>('button[aria-label="Actions for Found"]')!.click();
        await vi.advanceTimersByTimeAsync(10);
        [...document.querySelectorAll<HTMLButtonElement>(".track-menu button")].find((b) => b.textContent?.includes("Add to queue"))!.click();
        await vi.advanceTimersByTimeAsync(10);
      };
      const notice = () => target.querySelector("[data-testid=party-notice]")?.textContent;
      await add();
      expect(notice()).toBe("Found: That track is not available");
      await vi.advanceTimersByTimeAsync(5000);
      expect(notice()).toBeUndefined();
      await add();
      target.querySelectorAll<HTMLButtonElement>(".tabs button")[1]!.click();
      await vi.advanceTimersByTimeAsync(10);
      expect(notice()).toBeUndefined();
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides the library source unless the host shares it", async () => {
    handlers = {
      get_party_state: () => ({ ...base, settings: { ...base.settings, shareLibrary: false } }),
      search_source: () => ({ complete: true, results: [] }),
    };
    let target = render({ name: "Ann" });
    await settle();
    expect([...target.querySelectorAll('[role="tab"]')].find(tab => tab.textContent?.trim() === "My library")).toBeUndefined();
    expect(target.querySelector('[aria-label="Search scope"]')).toBeNull();
    expect(target.querySelector("[data-testid=party-online-only]")).not.toBeNull();
    await search(target, "song");
    expect(calls.some((c) => (c.args?.sourceIds as string[] | undefined)?.includes("library"))).toBe(false);
    destroy?.(); document.body.innerHTML = ""; calls.length = 0;

    handlers.get_party_state = () => ({ ...base, settings: { ...base.settings, shareLibrary: true } });
    target = render({ name: "Ann" });
    await settle();
    expect([...target.querySelectorAll('[role="tab"]')].find(tab => tab.textContent?.trim() === "My library")).toBeDefined();
    expect(target.querySelector("[data-testid=party-online-only]")).toBeNull();
  });

  it("lets Back close an open layer, and adds no history for tabs or an idle page", async () => {
    handlers = { get_party_state: () => base };
    const push = vi.spyOn(history, "pushState");
    try {
      const target = render({ name: "Ann" });
      await settle();
      await openTab(target, 1); await openTab(target, 0);
      expect(push).not.toHaveBeenCalled();
      const close = vi.fn();
      pushLayer(close);
      expect(push).toHaveBeenCalledTimes(1);
      window.dispatchEvent(new PopStateEvent("popstate", { state: null }));
      await settle();
      expect(close).toHaveBeenCalledTimes(1);
      destroy?.(); destroy = undefined;
      // Gone with the page.
      pushLayer(vi.fn());
      expect(push).toHaveBeenCalledTimes(1);
    } finally { push.mockRestore(); }
  });

  it("has the app's filters and sort, but no merged catalogs, result-type or download controls", async () => {
    handlers = {
      get_party_state: () => base,
      search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("b", "Beta", "deezer"), row("a", "Alpha", "deezer")] : [] }),
    };
    const target = render({ name: "Ann" });
    await settle();
    await search(target, "x");
    expect(titles(target)).toEqual(["Beta", "Alpha"]);
    await chooseSort(target, "title");
    await settle();
    expect(titles(target)).toEqual(["Alpha", "Beta"]);
    expect(target.querySelector('input[aria-label="Minimum duration"]')).not.toBeNull();
    expect(target.querySelector('button[aria-label="Sources, All sources"], button.sources-toggle')).not.toBeNull();
    expect(target.querySelector('button[aria-label="Merged catalogs"]')).toBeNull();
    // A lone "Tracks" type would choose nothing.
    expect(target.querySelector('[aria-label="Result type"]')).toBeNull();
    // On a phone the page takes the owner's compact search rules.
    expect(target.querySelector("main.party-guest")!.classList.contains("phone")).toBe(false);
    // A guest has no queue handler and may not queue the rest: nothing is left for the ⋯ menu to offer as a switch.
    target.querySelector<HTMLButtonElement>(".search-more")?.click();
    await settle();
    expect(target.querySelector('[aria-label="Play remaining loaded search results"]')).toBeNull();
    expect(target.textContent).not.toContain("Queue the rest of the results");
  });

  it("time to first result follows the fastest source, not the slowest (was: all providers)", async () => {
    const latency: Record<string, number> = { deezer: 20, itunes: 40, youtube: 500, musicbrainz: 500, discogs: 500, "youtube-music": 500, soundcloud: 500, bandcamp: 500, monochrome: 500 };
    const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
    // Before: one `search_tracks` call that waited for every online provider.
    const legacy = async () => { const start = performance.now(); await Promise.all(Object.values(latency).map(wait)); return performance.now() - start; };
    handlers = {
      get_party_state: () => base,
      search_source: async (args) => {
        const id = (args!.sourceIds as string[])[0];
        await wait(latency[id] ?? 500);
        return { complete: true, results: [row(`t-${id}`, `Song ${id}`, id)] };
      },
    };
    const target = render({ name: "Ann" });
    await settle();
    const start = performance.now();
    const before = await legacy();
    const input = target.querySelector<HTMLInputElement>('input[aria-label="Search music"]')!;
    input.value = "song";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    const submitted = performance.now();
    target.querySelector("form.search-form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    while (!target.querySelector(".result-row") && performance.now() - submitted < 2000) { await wait(5); await tick(); }
    const after = performance.now() - submitted;
    expect(start).toBeGreaterThan(0);
    expect(target.querySelector(".result-row")).not.toBeNull();
    console.info(`time to first result: before ${Math.round(before)} ms, after ${Math.round(after)} ms`);
    expect(after).toBeLessThan(before / 2);
    expect(titles(target).length).toBeLessThan(Object.keys(latency).length);
    await wait(600);
  });


  const playing = { ...base, nowPlaying: { ...base.nowPlaying, position: 30, duration: 200 } };
  it("shows the shared Now Playing view with artwork, title, artist and progress, and nothing of the host's own tools", async () => {
    handlers = { get_party_state: () => playing };
    const target = render({ name: "Ann" });
    await settle();
    expect(target.querySelector(".now-playing-view")).toBeNull(); // only while its tab is open
    await openTab(target, NOW);
    const view = target.querySelector(".now-playing-view")!;
    expect(view.querySelector("h1")!.textContent).toBe("Now Song");
    expect(view.textContent).toContain("Band");
    expect(view.textContent).toContain("added by Bob");
    expect(by(target, "party-progress")!.textContent).toContain("3:20");
    for (const gone of [".cards", ".favorite", ".lyrics-card", ".artist-link", ".album-link", ".artwork-menu", ".fullscreen-corner", "[data-np-overlay] *"]) {
      expect(view.querySelector(gone), gone).toBeNull();
    }
    expect(calls.map((c) => c.command).filter((c) => c !== "get_party_state")).toEqual([]);
  });

  it.each([
    ["host", "off", false, false], ["everyone", "off", true, false], ["host", "vote", false, true],
    ["host", "direct", false, true], ["everyone", "direct", true, true],
  ] as const)("pause %s and skip %s decide the buttons on Now Playing and the mini player", async (pauseControl, mode, pause, skip) => {
    handlers = { get_party_state: () => ({ ...playing, settings: { ...base.settings, pauseControl, skipMode: mode }, skip: { mode, votes: 0, needed: 3 } }) };
    const target = render();
    await settle();
    expect(Boolean(by(target, "party-mini-pause"))).toBe(pause);
    expect(Boolean(by(target, "party-mini-skip"))).toBe(skip);
    await openTab(target, NOW);
    expect(by(target, "party-mini")).toBeNull();
    expect(Boolean(by(target, "party-pause"))).toBe(pause);
    expect(Boolean(by(target, "party-skip"))).toBe(skip);
    expect(Boolean(by(target, "party-votes"))).toBe(mode === "vote");
  });

  it("follows the host's settings while the page is open", async () => {
    vi.useFakeTimers();
    try {
      let state: Record<string, unknown> = { ...playing, settings: { ...base.settings, pauseControl: "host" }, skip: { mode: "off", votes: 0, needed: 3 } };
      handlers = { get_party_state: () => state };
      const target = render({ intervalMs: 1000 });
      await vi.advanceTimersByTimeAsync(10);
      expect(by(target, "party-mini-pause")).toBeNull();
      state = { ...playing, settings: { ...base.settings, pauseControl: "everyone", shareLibrary: true } };
      await vi.advanceTimersByTimeAsync(1100);
      expect(by(target, "party-mini-pause")).not.toBeNull();
      expect(by(target, "party-online-only")).toBeNull();
    } finally { vi.useRealTimers(); }
  });

  const tap = async (stage: Element, x: number) => {
    for (const type of ["pointerdown", "pointerup", "pointerdown", "pointerup"]) {
      stage.dispatchEvent(Object.assign(new MouseEvent(type, { bubbles: true, clientX: x, clientY: 100, button: 0 }), { pointerType: "touch", pointerId: 1, isPrimary: true }));
    }
    await settle();
  };
  it.each([
    ["host", "vote", [] as string[]], ["everyone", "off", ["party_set_paused"]], ["host", "direct", ["party_vote_skip"]],
  ] as const)("a double tap on the artwork does only what the buttons may (pause %s, skip %s)", async (pauseControl, mode, expected) => {
    handlers = {
      get_party_state: () => ({ ...playing, settings: { ...base.settings, pauseControl }, skip: { mode, votes: 0, needed: 3 } }),
      party_set_paused: () => ({}), party_vote_skip: () => ({ skipped: true }),
    };
    const target = render();
    await settle();
    await openTab(target, NOW);
    const stage = target.querySelector<HTMLElement>(".artwork-stage")!;
    stage.getBoundingClientRect = () => ({ left: 0, width: 300, top: 0, height: 300, right: 300, bottom: 300, x: 0, y: 0, toJSON: () => ({}) });
    await tap(stage, 20); // left: no previous, no seeking
    await new Promise((r) => setTimeout(r, 350));
    await tap(stage, 150); // middle: pause
    await new Promise((r) => setTimeout(r, 350));
    await tap(stage, 280); // right: next
    expect(calls.map((c) => c.command).filter((c) => c !== "get_party_state")).toEqual(expected);
  });

  it("shows a host-private song by name only: no artwork address is used", async () => {
    const hidden = { id: "p", title: "Unknown track", artist: "" };
    handlers = { get_party_state: () => ({ ...playing, nowPlaying: { entryId: "e0", track: hidden, addedBy: "Host", position: 1, duration: 100 }, queue: [{ entryId: "e1", track: hidden, addedBy: "Host" }] }) };
    const target = render();
    await settle();
    expect(by(target, "party-mini")!.querySelector("img")).toBeNull();
    expect(by(target, "party-queue")!.querySelector("img")).toBeNull();
    await openTab(target, NOW);
    for (const img of target.querySelectorAll("img")) expect(img.getAttribute("src")).toMatch(/^data:/); // the drawn cover only
  });

  it("asks the server for the cover of a song without an address, never for one the host has not shared", async () => {
    web = true;
    const local = { id: "local:a", title: "Local", artist: "Band", provider: "local" };
    handlers = { get_party_state: () => ({ ...playing, nowPlaying: { ...playing.nowPlaying, track: local }, queue: [{ entryId: "e1", track: { ...local, id: "local:b" }, addedBy: "Host" }, { entryId: "e2", track: { id: "p", title: "Unknown track", artist: "" }, addedBy: "Ann" }] }) };
    const target = render();
    await settle();
    expect(by(target, "party-mini")!.querySelector("img")!.getAttribute("src")).toBe("/asset/track-artwork:local:a");
    expect([...by(target, "party-queue")!.querySelectorAll("img")].map((img) => img.getAttribute("src"))).toEqual(["/asset/track-artwork:local:b"]);
  });

  it("adds a found song when its title is tapped", async () => {
    handlers = {
      get_party_state: () => base,
      search_source: (args) => ({ complete: true, results: (args!.sourceIds as string[])[0] === "deezer" ? [row("d1", "Found", "deezer")] : [] }),
      party_add_to_queue: () => ({ added: true }),
    };
    const target = render({ name: "Ann" });
    await settle();
    await search(target, "found");
    target.querySelector<HTMLButtonElement>('.result-row .track-title[aria-label="Add Found to queue"]')!.click();
    await settle();
    expect(calls.filter((c) => c.command === "party_add_to_queue").map((c) => c.args)).toEqual([{ trackId: "d1" }]);
    expect(by(target, "party-notice")!.textContent).toBe("Added Found");
  });

  it("says the party has ended and offers nothing more", async () => {
    handlers = { get_party_state: () => ({ active: false }) };
    const target = render();
    await settle();
    expect(by(target, "party-ended")!.textContent).toBe("The party has ended.");
    expect(target.querySelector(".tabs, .now-playing-view, [data-testid=party-search-panel], [data-testid=party-queue]")).toBeNull();
  });

  it("drops the lost-contact notice once the host answers again", async () => {
    vi.useFakeTimers();
    try {
      let down = true;
      handlers = { get_party_state: () => { if (down) throw new Error("Failed to fetch"); return playing; } };
      const target = render({ intervalMs: 1000 });
      await vi.advanceTimersByTimeAsync(10);
      expect(by(target, "party-notice")!.textContent).toBe("Failed to fetch");
      down = false;
      await vi.advanceTimersByTimeAsync(1100);
      expect(by(target, "party-notice")).toBeNull();
    } finally { vi.useRealTimers(); }
  });
});
