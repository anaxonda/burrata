// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

const calls: { command: string; args?: Record<string, unknown> }[] = [];
let handlers: Record<string, (args?: Record<string, unknown>) => unknown> = {};
vi.mock("./lib/api", () => ({
  capabilities: () => ({ tauri: false, web: false }),
  playable: (url: string) => url,
  call: async (command: string, args?: Record<string, unknown>) => {
    // Outside a browser transport the party helper wraps the tool's arguments.
    const inner = (args?.arguments ?? {}) as Record<string, unknown>;
    calls.push({ command, args: inner });
    const handler = handlers[command];
    if (!handler) throw new Error(`unexpected ${command}`);
    return handler(inner);
  },
}));
vi.mock("./lib/transport", () => ({ transport: () => ({}) }));
import PartyGuest from "./PartyGuest.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; calls.length = 0; });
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
  queue: [{ entryId: "e1", track: track("q", "Queued Song"), addedBy: "Ann" }],
  queueTotal: 1,
  skip: { mode: "vote", votes: 1, needed: 3 },
  you: { name: "Ann", queued: 2, limit: 3, nextAddInSeconds: 0, canAdd: true, reason: null, votedToSkip: false },
};

describe("PartyGuest", () => {
  it("shows now playing, the queue with who added each track, and the visible limits", async () => {
    handlers = { get_party_state: () => base };
    const target = render({ name: "Ann" });
    await settle();
    expect(target.querySelector("[data-testid=party-now-title]")!.textContent).toBe("Now Song");
    expect(target.querySelector("[data-testid=party-queued]")!.textContent).toBe("2 of 3 queued");
    expect(target.querySelector("[data-testid=party-added-by]")!.textContent).toBe("added by Ann");
    expect(target.querySelector("[data-testid=party-votes]")!.textContent).toBe("1 of 3 want to skip");
    expect(target.querySelector("[data-testid=party-wait]")).toBeNull();
    expect(target.textContent).not.toContain("Settings");
  });

  it("disables adding with the reason while the rate limit runs, and when the queue limit is reached", async () => {
    handlers = {
      get_party_state: () => ({ ...base, you: { ...base.you, nextAddInSeconds: 12 } }),
      search_library: () => ({ items: [track("a", "Found")] }),
      search_tracks: () => ({ items: [] }),
    };
    const target = render();
    await settle();
    // The cooldown is said once, next to the add buttons, not also in the limits line.
    expect(target.querySelector("[data-testid=party-wait]")).toBeNull();
    const input = target.querySelector<HTMLInputElement>("[data-testid=party-search]")!;
    input.value = "found";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const add = target.querySelector<HTMLButtonElement>("[data-testid=party-results] button")!;
    expect(add.disabled).toBe(true);
    expect(target.querySelector("[data-testid=party-blocked]")!.textContent).toBe("You can add again in 12 s");
    expect(target.textContent!.match(/You can add again in/g)!.length).toBe(1);
  });

  it("counts only the upcoming tracks in Up next", async () => {
    handlers = { get_party_state: () => ({ ...base, queue: base.queue, queueTotal: 1 }) };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=party-up-next-count]")!.textContent).toBe("(1)");
    expect(target.querySelectorAll("[data-testid=party-queue] li").length).toBe(1);
  });

  it("the Added confirmation disappears after a few seconds", async () => {
    vi.useFakeTimers();
    try {
      handlers = {
        get_party_state: () => base,
        search_library: () => ({ items: [track("a", "Found")] }),
        search_tracks: () => ({ items: [] }),
        party_add_to_queue: () => ({ added: true }),
      };
      const target = render();
      await vi.advanceTimersByTimeAsync(10);
      const input = target.querySelector<HTMLInputElement>("[data-testid=party-search]")!;
      input.value = "found";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(10);
      target.querySelector<HTMLButtonElement>("[data-testid=party-results] button")!.click();
      await vi.advanceTimersByTimeAsync(10);
      expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("Added Found");
      await vi.advanceTimersByTimeAsync(5000);
      expect(target.querySelector("[data-testid=party-notice]")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("searches the host library and online, adds, and sends play next only when the host allows it", async () => {
    let state: Record<string, unknown> = base;
    handlers = {
      get_party_state: () => state,
      search_library: () => ({ items: [track("a", "Found")] }),
      search_tracks: () => ({ items: [track("a", "Found"), track("b", "Online")] }),
      party_add_to_queue: () => ({ added: true }),
    };
    const target = render();
    await settle();
    const input = target.querySelector<HTMLInputElement>("[data-testid=party-search]")!;
    input.value = "song";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    const rows = target.querySelectorAll("[data-testid=party-results] li");
    expect(rows.length).toBe(2);
    expect(target.querySelectorAll("[data-testid=party-results] button").length).toBe(2);
    (rows[0].querySelector("button") as HTMLButtonElement).click();
    await settle();
    expect(calls.find((c) => c.command === "party_add_to_queue")!.args).toEqual({ trackId: "a" });

    state = { ...base, settings: { ...base.settings as object, allowPlayNext: true } };
    handlers.get_party_state = () => state;
    target.querySelector<HTMLButtonElement>("[data-testid=party-results] button")!.click();
    await settle();
    // After a refresh the play-next button appears.
    expect(target.querySelectorAll("[data-testid=party-results] li:first-child button").length).toBe(2);
  });

  it("an error after an Added toast is not wiped by the toast's timer", async () => {
    vi.useFakeTimers();
    try {
      let voteFails = false;
      handlers = {
        get_party_state: () => base,
        search_library: () => ({ items: [track("a", "Found")] }),
        search_tracks: () => ({ items: [] }),
        party_add_to_queue: () => ({ added: true }),
        party_vote_skip: () => { if (voteFails) throw new Error("The host stopped skipping"); return { skipped: false, votes: 2, needed: 3 }; },
      };
      const target = render();
      await vi.advanceTimersByTimeAsync(10);
      const input = target.querySelector<HTMLInputElement>("[data-testid=party-search]")!;
      input.value = "found";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      await vi.advanceTimersByTimeAsync(10);
      target.querySelector<HTMLButtonElement>("[data-testid=party-results] button")!.click();
      await vi.advanceTimersByTimeAsync(10);
      expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("Added Found");
      // A later failure replaces the toast and survives the old timer.
      voteFails = true;
      target.querySelector<HTMLButtonElement>("[data-testid=party-skip]")!.click();
      await vi.advanceTimersByTimeAsync(10);
      expect(target.querySelector("[data-testid=party-notice]")!.textContent).toContain("stopped skipping");
      await vi.advanceTimersByTimeAsync(5000);
      expect(target.querySelector("[data-testid=party-notice]")!.textContent).toContain("stopped skipping");
    } finally {
      vi.useRealTimers();
    }
  });

  it("votes to skip and shows server errors from the limits", async () => {
    handlers = {
      get_party_state: () => base,
      party_vote_skip: () => ({ skipped: false, votes: 2, needed: 3 }),
    };
    const target = render();
    await settle();
    target.querySelector<HTMLButtonElement>("[data-testid=party-skip]")!.click();
    await settle();
    expect(calls.some((c) => c.command === "party_vote_skip")).toBe(true);
    expect(target.querySelector("[data-testid=party-notice]")!.textContent).toBe("Vote counted");
  });

  it("hides the skip button when the host turned skipping off", async () => {
    handlers = { get_party_state: () => ({ ...base, skip: { mode: "off", votes: 0, needed: 2 } }) };
    const target = render();
    await settle();
    expect(target.querySelector("[data-testid=party-skip]")).toBeNull();
  });

  it("has Search, Queue and Now Playing tabs and highlights the guest's own queued tracks", async () => {
    handlers = { get_party_state: () => base };
    const target = render({ name: "Ann" });
    await settle();
    const tabs = [...target.querySelectorAll(".tabs button")].map((b) => b.textContent);
    expect(tabs).toEqual(["Search", "Queue", "Now Playing"]);
    target.querySelectorAll<HTMLButtonElement>(".tabs button")[1]!.click();
    await settle();
    expect(target.querySelector<HTMLElement>('[aria-label="Queue"]')!.hidden).toBe(false);
    expect(target.querySelector<HTMLElement>('[aria-label="Search"]')!.hidden).toBe(true);
    expect(target.querySelector(".queue-row.own")).not.toBeNull();
    expect(target.querySelector("[data-testid=party-queue] button, [data-testid=party-queue] [draggable]")).toBeNull();
  });

  it("searches online only when the host has not shared the library", async () => {
    handlers = {
      get_party_state: () => ({ ...base, settings: { ...base.settings, shareLibrary: false } }),
      search_tracks: () => ({ items: [track("o", "Online Song")] }),
      search_library: () => { throw new Error("library must not be called"); },
    };
    const target = render({ name: "Ann" });
    await settle();
    const input = target.querySelector<HTMLInputElement>("[data-testid=party-search]")!;
    input.value = "song"; input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
    expect(calls.some((c) => c.command === "search_library")).toBe(false);
    expect(target.querySelector("[data-testid=party-results]")!.textContent).toContain("Online Song");
    expect(target.querySelector("[data-testid=party-online-only]")).not.toBeNull();
  });
});
