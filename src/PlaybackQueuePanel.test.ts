// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PlaybackQueuePanel from "./PlaybackQueuePanel.svelte";
// @ts-expect-error Reuse the reactive Svelte prop proxy for queue updates.
import { proxy } from "../node_modules/svelte/src/internal/client/proxy.js";
import type { Track } from "./lib/types";
import { setTransport, transport } from "./lib/transport";

const track: Track = { id: "queue-1", provider: "library", providerId: "queue-1", sourceUrl: "https://example.test/track", artist: "Queue Artist", title: "Queued Track", favorite: false, provenance: {} };
const radioTrack: Track = { id: "radio-1", provider: "radio", providerId: "radio-1", sourceUrl: "https://example.test/live", artist: "Radio Artist", title: "Known On Air Song", favorite: false, provenance: {} };
const heardTrack: Track = { ...radioTrack, id: "heard-1", title: "Previously Heard Song" };
const originalResizeObserver = globalThis.ResizeObserver;
const originalShowModal = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");
beforeEach(() => {
  globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver;
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: function(this: HTMLDialogElement) { this.setAttribute("open", ""); } });
});
let cleanup: (() => void) | undefined;
afterEach(() => {
  cleanup?.(); cleanup = undefined; document.body.innerHTML = "";
  globalThis.ResizeObserver = originalResizeObserver;
  if (originalShowModal) Object.defineProperty(HTMLDialogElement.prototype, "showModal", originalShowModal);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
});

function resetRender() {
  const stop = cleanup as (() => void) | undefined;
  stop?.(); cleanup = undefined; document.body.innerHTML = "";
}

function render(props: Record<string, unknown> = {}) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PlaybackQueuePanel, { target, props: {
    tracks: [track], currentIndex: 0, position: 0, repeatMode: "off", shuffleEnabled: false,
    onClose: vi.fn(), onPlay: vi.fn(), onMove: vi.fn(), onRemove: vi.fn(), onSeek: vi.fn(),
    onToggleShuffle: vi.fn(), onCycleRepeat: vi.fn(), ...props,
  } as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("PlaybackQueuePanel filter", () => {
  it("shows a chapter origin without a parent badge and preserves queue playback", async () => {
    const onPlay = vi.fn();
    const target = render({ onPlay, tracks: [{ ...track, album: "Live set", playbackRange: {
      parentTrackId: "parent", chapterId: "one", parentTitle: "Live set", sourceUrl: track.sourceUrl, startTime: 65, endTime: 170,
    } }] });
    await tick();
    expect(target.querySelector(".chapter-link")?.textContent).toBe("from Live set");
    expect(target.querySelector(".set-tracks-badge")).toBeNull();
    target.querySelector<HTMLButtonElement>(".chapter-play")!.click();
    expect(onPlay).toHaveBeenCalledWith(0);
  });

  it("narrows the queue rows with the shared filter field", async () => {
    const rows = [["a", "Blue Train"], ["b", "Kind of Blue"], ["c", "So What"]].map(([id, title]) => ({ ...track, id, providerId: id, title }));
    const target = render({ tracks: rows });
    await tick();
    expect(target.querySelectorAll("article[data-queue-index]")).toHaveLength(3);
    const field = target.querySelector<HTMLInputElement>('input[aria-label="Filter queue"]')!;
    field.value = "blue"; field.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    expect(target.querySelectorAll("article[data-queue-index]")).toHaveLength(2);
  });
});

describe("PlaybackQueuePanel during a party", () => {
  it("shows who added each party track and offers Block guest from the row menu", async () => {
    const rows = ["a", "b"].map(id => ({...track, id, providerId:id, title:id}));
    const onPartyBlock = vi.fn();
    const target = render({ tracks: rows, entryIds: ["e0", "e1"], partyItems: { e1: { addedBy: "Ann", addedById: "g1" } }, onPartyBlock });
    await tick();
    expect(target.querySelectorAll(".party-added-by")).toHaveLength(1);
    expect(target.querySelector(".party-added-by")!.textContent).toBe("added by Ann");
    expect(target.querySelectorAll("article.party-added")).toHaveLength(1);
    target.querySelector<HTMLElement>('article[data-queue-index="1"] summary')!.click();
    await tick();
    const block = [...document.querySelectorAll<HTMLButtonElement>("button.party-block")][0];
    expect(block?.textContent).toContain("Block guest Ann");
    block!.click();
    expect(onPartyBlock).toHaveBeenCalledWith("g1", "Ann");
  });
  it("shows nothing party-related outside a party", async () => {
    const target = render({ tracks: [track], entryIds: ["e0"] });
    await tick();
    expect(target.querySelector(".party-added-by")).toBeNull();
  });
});

describe("PlaybackQueuePanel", () => {
  it("shows bounded page range and requests previous/next offsets", async () => {
    const onPageChange = vi.fn();
    const rows = Array.from({length: 50}, (_, index) => ({...track, id:`page-${index}`, title:`Track ${index}`}));
    const target = render({tracks:rows, queueOffset:50, queueTotal:120, onPageChange});
    await tick();
    expect(target.querySelector('[aria-label="Queue pages"]')?.textContent).toContain("Tracks 51–100 of 120");
    const buttons = target.querySelectorAll<HTMLButtonElement>('[aria-label="Queue pages"] button');
    buttons[0]!.click(); buttons[1]!.click();
    expect(onPageChange.mock.calls).toEqual([[0], [100]]);
  });

  it("uses the stable page limit when navigating back from a partial final page", async () => {
    const onPageChange=vi.fn();
    const rows=Array.from({length:20},(_,index)=>({...track,id:`last-${index}`,title:`Last ${index}`}));
    const target=render({tracks:rows,queueOffset:100,queueTotal:120,queueLimit:50,onPageChange});
    await tick();
    const buttons=target.querySelectorAll<HTMLButtonElement>('[aria-label="Queue pages"] button');
    expect(target.querySelector('[aria-label="Queue pages"]')?.textContent).toContain("Tracks 101–120 of 120");
    expect(buttons[1]!.disabled).toBe(true);
    buttons[0]!.click();
    expect(onPageChange).toHaveBeenCalledWith(50);
  });

  it("groups unplayed user-queued tracks under Next up above the list context", async () => {
    const rows = ["current", "queued-a", "queued-b", "context-a", "context-b"].map(id => ({...track, id, providerId:id, title:id}));
    const target = render({tracks:rows, entryIds:["e0","e1","e2","e3","e4"], userQueuedEntryIds:["e1","e2"], contextName:"Road trip"});
    await tick();
    const headings = [...target.querySelectorAll(".queue-section-heading")].map(node => node.textContent);
    expect(headings).toEqual(["Next up", "Next from: Road trip"]);
    const order = [...target.querySelectorAll(".queue-list > h3, .queue-list > article")].map(node =>
      node.tagName === "H3" ? `#${node.textContent}` : node.querySelector("strong")?.textContent);
    expect(order).toEqual(["current", "#Next up", "queued-a", "queued-b", "#Next from: Road trip", "context-a", "context-b"]);
    expect([...target.querySelectorAll("article")].map(node => node.getAttribute("data-queue-origin")))
      .toEqual(["context", "userQueued", "userQueued", "context", "context"]);
  });

  it("shows no sections without user-queued tracks and an unnamed context fallback", async () => {
    const rows = ["current", "queued", "context"].map(id => ({...track, id, providerId:id, title:id}));
    const plain = render({tracks:rows, entryIds:["e0","e1","e2"]});
    await tick();
    expect(plain.querySelectorAll(".queue-section-heading")).toHaveLength(0);
    resetRender();
    const target = render({tracks:rows, entryIds:["e0","e1","e2"], userQueuedEntryIds:["e1"]});
    await tick();
    expect([...target.querySelectorAll(".queue-section-heading")].map(node => node.textContent)).toEqual(["Next up", "Next from your list"]);
    // A played user-queued occurrence is history, not Next up.
    resetRender();
    const played = render({tracks:rows, entryIds:["e0","e1","e2"], userQueuedEntryIds:["e1"], currentIndex:1});
    await tick();
    expect(played.querySelectorAll(".queue-section-heading")).toHaveLength(0);
  });

  it("shows hearts for saved favorites including duplicate queue occurrences", async () => {
    const other = {...track, id:"not-favorite", title:"Other track"};
    const target = render({tracks:[track, other, track], favoriteTrackIds:[track.id]}); await tick();
    const rows = [...target.querySelectorAll("article")];
    expect(rows.map(row => Boolean(row.querySelector('[aria-label="Favorited"]')))).toEqual([true,false,true]);
  });

  it("uses embedded favorite state when no saved favorite list is supplied", async () => {
    const target = render({tracks:[{...track, favorite:true}]}); await tick();
    expect(target.querySelector('.track-select [aria-label="Favorited"] svg')?.getAttribute('fill')).toBe("currentColor");
  });

  it("requests saved row data only when a queue row enters the viewport", async () => {
    let notify!: IntersectionObserverCallback;
    const nodes: Element[] = [];
    const onVisibleTrack = vi.fn();
    vi.stubGlobal("IntersectionObserver", class {
      constructor(callback: IntersectionObserverCallback) { notify = callback; }
      observe(node: Element) { if (!nodes.includes(node)) nodes.push(node); }
      unobserve() {} disconnect() {}
    });
    try {
      const second = {...track,id:"queue-2",title:"Second"};
      render({tracks:[track,second],onVisibleTrack});
      await tick();
      expect(onVisibleTrack).not.toHaveBeenCalled();
      notify([{target:nodes[1]!,isIntersecting:true} as IntersectionObserverEntry], {} as IntersectionObserver);
      await tick();
      expect(onVisibleTrack).toHaveBeenCalledExactlyOnceWith(second);
    } finally { cleanup?.(); cleanup=undefined; vi.unstubAllGlobals(); }
  });

  it("filters downloaded rows while retaining original queue occurrence indexes", async () => {
    const onPlay=vi.fn();
    const downloaded={...track,id:"downloaded",title:"Downloaded recording",localAvailability:"available"};
    const missing={...track,id:"missing",title:"Missing recording",localAvailability:"missing",localPath:"/missing.flac"};
    const rows=[track,downloaded,missing];const target=render({tracks:rows,currentIndex:0,onPlay});await tick();
    const chip=(label:string)=>[...target.querySelectorAll<HTMLButtonElement>('.fp-chip')].find(b=>b.textContent===label)!;
    chip("Downloaded").click();await tick();
    expect(target.querySelectorAll('.queue-list article')).toHaveLength(1);
    target.querySelector<HTMLButtonElement>('[aria-label="Play Downloaded recording"]')!.click();expect(onPlay).toHaveBeenCalledWith(1);
    chip("Not downloaded").click();await tick();
    expect(target.querySelector('[aria-label="Play Downloaded recording"]')).toBeNull();
    expect(target.querySelector('[aria-label="Play Missing recording"]')).not.toBeNull();
    expect(rows).toHaveLength(3);
  });

  it("returns focus to the queue action trigger when Escape closes its overflow menu", async () => {
    const target = render();
    const details = target.querySelector<HTMLDetailsElement>("details.queue-more")!;
    const summary = details.querySelector<HTMLElement>("summary")!;
    summary.click(); await tick();
    await tick();
    const action = details.querySelector<HTMLButtonElement>(".queue-more-menu button")!;
    action.focus();
    const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    action.dispatchEvent(escape);
    await tick();
    expect(escape.defaultPrevented).toBe(true);
    expect(details.open).toBe(false);
    expect(document.activeElement).toBe(summary);
  });

  it("closes the overflow menu on resize without moving focus to its trigger", async () => {
    const target = render();
    const details = target.querySelector<HTMLDetailsElement>("details.queue-more")!;
    details.querySelector<HTMLElement>("summary")!.click(); await tick();
    await tick();
    expect(details.open).toBe(true);
    const sentinel = document.createElement("button"); sentinel.textContent = "Resize focus sentinel"; document.body.append(sentinel); sentinel.focus();
    window.dispatchEvent(new Event("resize"));
    await tick();
    expect(details.open).toBe(false);
    expect(document.activeElement).toBe(sentinel);
  });

  it.each(["revision", "occurrence", "current selection"] as const)(
    "closes an open queue menu when the %s changes without replacing tracks",
    async change => {
      const props = proxy({
        tracks: [track, track], entryIds: ["current", "upcoming"], queueRevision: 1,
        currentIndex: 0, position: 0, repeatMode: "off", shuffleEnabled: false,
        onClose: vi.fn(), onPlay: vi.fn(), onMove: vi.fn(), onRemove: vi.fn(), onSeek: vi.fn(),
        onToggleShuffle: vi.fn(), onCycleRepeat: vi.fn(),
      });
      const instance = mount(PlaybackQueuePanel, { target: document.body, props });
      cleanup = () => unmount(instance);
      await tick();
      const trigger = document.querySelectorAll<HTMLElement>("details.queue-more summary")[1]!;
      trigger.click();
      await tick();
      expect(trigger.getAttribute("aria-expanded")).toBe("true");
      if (change === "revision") props.queueRevision++;
      else if (change === "occurrence") props.entryIds[1] = "replacement";
      else props.currentIndex = 1;
      await tick();
      expect(trigger.getAttribute("aria-expanded")).toBe("false");
      expect(document.querySelector("dialog.queue-more-menu")).toBeNull();
      expect(props.onPlay).not.toHaveBeenCalled();
      expect(props.onRemove).not.toHaveBeenCalled();
    },
  );

  it("uses the shared action frame and keyboard navigation without enabling current-track removal", async () => {
    const target = render({ tracks: [track, { ...track, id: "next", title: "Next" }, { ...track, id: "last", title: "Last" }], currentIndex: 1 });
    const summary=target.querySelectorAll<HTMLElement>(".queue-list article summary")[1]!;
    summary.click(); await tick();
    const menu=target.querySelector<HTMLDialogElement>("dialog.action-menu.queue-more-menu")!;
    expect(menu.getAttribute("aria-label")).toBe("Actions for Next");
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    const actions=[...menu.querySelectorAll<HTMLButtonElement>(":scope > button")];
    // The current queue entry cannot be removed: the canonical "Remove from queue" entry is not offered for it.
    expect(actions.find(button=>button.textContent?.trim()==="Remove from queue")).toBeUndefined();
    for(const action of actions) Object.defineProperty(action,"getClientRects",{value:()=>[{width:100,height:32}]});
    menu.dispatchEvent(new KeyboardEvent("keydown",{key:"Home",bubbles:true,cancelable:true}));
    expect(document.activeElement?.textContent?.trim()).toBe("Play");
    menu.dispatchEvent(new KeyboardEvent("keydown",{key:"End",bubbles:true,cancelable:true}));
    expect(document.activeElement?.textContent?.trim()).toBe("Clear below");
    menu.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true,cancelable:true}));await tick();
    expect(target.querySelector("dialog.action-menu")).toBeNull();
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(summary);
  });

  it("labels the panel as the queue and provides info for queued tracks", async () => {
    const onInfoTrack = vi.fn();
    const target = render({ onInfoTrack });
    expect(target.querySelector(".queue-header h2")?.textContent).toContain("Queue");
    expect(target.querySelector(".queue-header h2")?.textContent).not.toContain("Up next");
    const more = target.querySelector<HTMLElement>('[aria-label="More actions for Queued Track"]')!;
    more.click(); await tick();
    const infoAction = [...target.querySelectorAll<HTMLButtonElement>('.queue-more-menu button')].find(button => button.textContent?.trim() === "Track information")!;
    expect(infoAction.querySelector('svg[aria-hidden="true"]')).not.toBeNull();
    infoAction.click();
    expect(onInfoTrack).toHaveBeenCalledWith(track);
  });

  it("adds the chosen queue occurrence to a playlist without losing its chapter range", async () => {
    const firstRange = { parentTrackId: track.id, chapterId: "chapter-1", sourceUrl: track.sourceUrl, startTime: 0, endTime: 60, parentTitle: track.title };
    const secondRange = { ...firstRange, chapterId: "chapter-2", startTime: 60, endTime: 120 };
    const firstOccurrence = { ...track, playbackRange: firstRange };
    const secondOccurrence = { ...track, playbackRange: secondRange };
    const onAddToPlaylist = vi.fn();
    const onRemove = vi.fn();
    const onPlay = vi.fn();
    const target = render({ tracks: [firstOccurrence, secondOccurrence], currentIndex: 0, onAddToPlaylist, onRemove, onPlay });
    await tick();

    const menus = target.querySelectorAll<HTMLDetailsElement>('.queue-list article details.queue-more');
    const selected = target.querySelectorAll<HTMLButtonElement>(".queue-drag-select")[0]!;
    selected.click();
    const playSecond = target.querySelectorAll<HTMLButtonElement>(".track-select")[1]!;
    playSecond.focus();
    for (const key of [new KeyboardEvent("keydown", { key: "F10", bubbles: true, cancelable: true }),
      new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true })]) {
      playSecond.dispatchEvent(key);
      await tick();
      expect(key.defaultPrevented).toBe(false);
      expect(menus[1]!.open).toBe(false);
    }
    const focus = vi.spyOn(playSecond, "focus");
    const shortcut = new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true });
    playSecond.dispatchEvent(shortcut); await tick();
    expect(focus).toHaveBeenCalledWith({ preventScroll: true });
    focus.mockRestore();
    expect(shortcut.defaultPrevented).toBe(true);
    expect(menus[0]!.open).toBe(false);
    const dialog = menus[1]!.querySelector("dialog")!;
    expect(dialog).not.toBeNull();
    dialog.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await tick();
    expect(document.activeElement).toBe(playSecond);
    const contextClick = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    menus[1]!.closest("article")!.dispatchEvent(contextClick); await tick();
    expect(contextClick.defaultPrevented).toBe(true);
    const openMenu = menus[1]!.querySelector("dialog");
    const repeatedContextClick = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    menus[1]!.closest("article")!.dispatchEvent(repeatedContextClick);
    await tick();
    expect(repeatedContextClick.defaultPrevented).toBe(true);
    expect(menus[1]!.querySelector("dialog")).toBe(openMenu);
    expect(selected.getAttribute("aria-pressed")).toBe("true");
    const addAction = [...menus[1]!.querySelectorAll<HTMLButtonElement>(".queue-more-menu button")].find(button => button.textContent?.trim() === "Add to playlist…")!;
    expect(addAction.querySelector('svg[aria-hidden="true"]')).not.toBeNull();
    addAction.click();

    expect(onAddToPlaylist).toHaveBeenCalledOnce();
    expect(onAddToPlaylist).toHaveBeenCalledWith(secondOccurrence, 1);
    expect((onAddToPlaylist.mock.calls[0]![0] as Track).playbackRange).toEqual(secondRange);
    expect(target.querySelectorAll(".queue-list article")).toHaveLength(2);
    expect(target.querySelectorAll(".queue-list article.current")).toHaveLength(1);
    expect(onRemove).not.toHaveBeenCalled();
    expect(onPlay).not.toHaveBeenCalled();
  });

  it("shows prior session detections above the current radio song with normal actions", async () => {
    const onIdentifyRadio = vi.fn(), onPlayRadioTrack = vi.fn(), onContextRadioTrack = vi.fn();
    const target = render({
      radioNowPlaying: radioTrack, radioStationName: "Late Night FM", radioRecognizing: false, onIdentifyRadio,
      radioQueueHistory: [{ id: "listen-occurrence-1", track: heardTrack, playedAt: "2026-10-14T12:30:00Z", stationName: "Late Night FM" }],
      onPlayRadioTrack, onContextRadioTrack,
    });
    expect(target.querySelector('[aria-label="Radio currently playing"]')?.textContent).toContain("Known On Air Song");
    expect(target.querySelector('[aria-label="Radio currently playing"]')?.textContent).toContain("Late Night FM");
    target.querySelector<HTMLButtonElement>(".identify")!.click();
    expect(onIdentifyRadio).toHaveBeenCalledOnce();

    expect(target.querySelector('[aria-label="Previously detected on this radio session"]')?.textContent).toContain("Played earlier this session");
    expect(target.querySelector(".history-list")?.textContent).toContain("Previously Heard Song");
    expect(target.querySelector(".history-list")?.textContent).toContain("Detected on Late Night FM");
    expect(target.querySelector('[aria-label="Previously detected on this radio session"]')!.compareDocumentPosition(target.querySelector('[aria-label="Radio currently playing"]')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    target.querySelector<HTMLButtonElement>('[aria-label="Play detected radio track Previously Heard Song"]')!.click();
    target.querySelector<HTMLButtonElement>('[aria-label="Actions for Previously Heard Song"]')!.click();
    target.querySelector<HTMLButtonElement>('[aria-label="Actions for Known On Air Song"]')!.click();
    expect(onPlayRadioTrack).toHaveBeenCalledWith(heardTrack);
    expect(onContextRadioTrack).toHaveBeenNthCalledWith(1, heardTrack);
    expect(onContextRadioTrack).toHaveBeenNthCalledWith(2, radioTrack);
  });

  it("disables identify while recognition is running", async () => {
    const target = render({ radioNowPlaying: radioTrack, radioRecognizing: true, onIdentifyRadio: vi.fn() });
    expect(target.querySelector<HTMLButtonElement>(".identify")?.disabled).toBe(true);
  });


  it("identifies active non-radio audio from the expanded queue and disables while busy", async () => {
    const onIdentifyCurrent = vi.fn();
    const target = render({ onIdentifyCurrent, identifyingCurrentAudio: false });
    const identify = target.querySelector<HTMLButtonElement>('[aria-label="Identify currently playing audio"]');
    expect(identify?.textContent).toContain("Identify audio");
    identify!.click();
    expect(onIdentifyCurrent).toHaveBeenCalledOnce();

    resetRender();
    const busyTarget = render({ onIdentifyCurrent, identifyingCurrentAudio: true });
    const busyIdentify = busyTarget.querySelector<HTMLButtonElement>(".identify");
    expect(busyIdentify?.disabled).toBe(true);
    expect(busyIdentify?.textContent).toContain("Identifying");
  });

  it("does not show the generic identify action unless current audio is eligible", async () => {
    const target = render();
    expect(target.querySelector('[aria-label="Identify currently playing audio"]')).toBeNull();
  });

  it("keeps the queue row usable when artist and duration metadata are absent", async () => {
    const target = render({ tracks: [{ ...track, artist: "", durationSeconds: undefined }] });
    expect(target.querySelector(".track-copy small")?.textContent).toBe("Unknown artist");
    expect(target.querySelector(".track-duration")).toBeNull();
    expect(target.querySelector('[aria-label="Playing Queued Track"]')).toBeTruthy();
    expect(target.querySelectorAll("article > .queue-more")).toHaveLength(1);
    expect(target.querySelector(".row-controls")).toBeNull();
    expect(target.querySelector(".queue-controls")).toBeNull();
  });

  it("moves and removes queued tracks from the overflow menu", async () => {
    const onMove = vi.fn(), onRemove = vi.fn();
    const target = render({ tracks: [track, { ...track, id: "queue-2", title: "Next Track" }], currentIndex: 0, onMove, onRemove });
    const more = target.querySelector<HTMLElement>('[aria-label="More actions for Next Track"]')!;
    more.click(); await tick();
    const menu = more.closest("details")!.querySelector(".queue-more-menu")!;
    const buttons = [...menu.querySelectorAll<HTMLButtonElement>("button")];
    buttons.find(button => button.textContent === "Move up")!.click();
    expect(onMove).toHaveBeenCalledWith(1, 0);
    more.click(); await tick();
    more.closest("details")!.querySelector<HTMLButtonElement>('.queue-more-menu button[data-action="removeFromQueue"]')!.click();
    expect(onRemove).toHaveBeenCalledWith(1);
  });

  it("supports modifier selection, inverse selection, and removing exact selected occurrences", async () => {
    const onRemoveMany = vi.fn();
    const rows = [track, { ...track, title: "Duplicate occurrence" }, { ...track, title: "Last occurrence" }];
    const target = render({ tracks: rows, onRemoveMany });
    await tick();
    const tracks = target.querySelectorAll<HTMLButtonElement>(".queue-list article .queue-drag-select");
    tracks[1]!.dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true }));
    await tick();
    const selects = target.querySelectorAll<HTMLButtonElement>(".queue-list article .queue-drag-select");
    expect(selects[1]!.getAttribute("aria-pressed")).toBe("true");
    target.querySelector<HTMLButtonElement>('.queue-selection .action-more')!.click(); await tick();
    target.querySelector<HTMLButtonElement>('.queue-selection .invert-selection')!.click();
    await tick();
    expect([...target.querySelectorAll<HTMLElement>(".queue-list article")].map(row => row.classList.contains("queue-selected"))).toEqual([true, false, true]);
    target.querySelector<HTMLButtonElement>('.queue-selection .action-more')!.click(); await tick();
    [...target.querySelectorAll<HTMLButtonElement>('.queue-selection .selection-menu button')].find(item => item.textContent === "Remove from queue")!.click();
    expect(onRemoveMany).toHaveBeenCalledWith([2]);
  });

  it("clears all occurrences and clears only rows below the chosen row", async () => {
    const onRemoveMany = vi.fn();
    const rows = [track, { ...track, id: "queue-2", title: "Next" }, { ...track, id: "queue-3", title: "Last" }];
    const target = render({ tracks: rows, onRemoveMany });
    const clear = target.querySelector<HTMLButtonElement>(".clear-queue")!;
    expect(clear.classList.contains("danger")).toBe(true);
    expect(clear.disabled).toBe(false);
    clear.click();
    expect(onRemoveMany).toHaveBeenLastCalledWith([2, 1]);

    const more = target.querySelector<HTMLElement>('[aria-label="More actions for Queued Track"]')!;
    more.click(); await tick();
    const clearBelow = [...target.querySelectorAll<HTMLButtonElement>(".queue-more-menu button")].find(button => button.textContent?.trim() === "Clear below")!;
    clearBelow.click();
    expect(onRemoveMany).toHaveBeenLastCalledWith([2, 1]);
  });

  it("dispatches an explicit upcoming sort using the selected shared sort field and direction", async () => {
    const onSortUpcoming = vi.fn();
    const target = render({
      tracks: [track, { ...track, id: "queue-2", title: "Next Track" }, { ...track, id: "queue-3", title: "Another Next Track" }],
      currentIndex: 0,
      onSortUpcoming,
    });
    target.querySelector<HTMLButtonElement>('.queue-sort-upcoming [data-sort="artist"]')!.click();
    await tick();
    expect(onSortUpcoming).toHaveBeenLastCalledWith("artist", "asc");
    target.querySelector<HTMLButtonElement>('.queue-sort-upcoming .sm-dir button[aria-pressed="false"]')!.click();
    await tick();
    expect(onSortUpcoming).toHaveBeenCalledWith("artist", "desc");
  });

  it("hides upcoming sorting when only one track remains after the current occurrence", async () => {
    const target = render({
      tracks: [track, { ...track, id: "queue-2", title: "Final Upcoming Track" }],
      currentIndex: 0,
      onSortUpcoming: vi.fn(),
    });
    expect(target.querySelector(".queue-sort-upcoming")).toBeNull();
  });

  it("marks only the current queue occurrence and the current-audio chapter as buffering", async () => {
    const chapter = { id: "chapter-1", title: "First Chapter", startTime: 0, endTime: 120, confidence: "high" };
    const duplicate = { ...track };
    const range = { parentTrackId: duplicate.id, chapterId: chapter.id, sourceUrl: "https://source.test/audio", startTime: 0, endTime: 120, parentTitle: duplicate.title };
    const activePlaybackTrack = { ...duplicate, id: `chapter:${duplicate.id}:${chapter.id}`, playbackRange: range };
    const target = render({
      tracks: [track, duplicate], currentIndex: 1, chaptersByTrack: { [track.id]: [chapter], [duplicate.id]: [chapter] },
      chapterRangesByTrack: { [track.id]: { [chapter.id]: { ...range, parentTrackId: track.id } }, [duplicate.id]: { [chapter.id]: range } },
      chapters: [chapter], position: 20, activePlaybackTrack, buffering: true,
    });
    const queueRows = [...target.querySelectorAll<HTMLElement>(".queue-list article")];
    expect(queueRows.map(row => row.classList.contains("current"))).toEqual([false, true]);
    expect(queueRows.map(row => row.getAttribute("aria-busy"))).toEqual([null, "true"]);
    expect(queueRows.map(row => row.querySelector(".track-index")?.textContent)).toEqual(["01", "…"]);
    expect(queueRows[1].querySelector(".track-select")?.getAttribute("aria-label")).toBe("Buffering Queued Track");
    const activeChapterButton = target.querySelector<HTMLButtonElement>(".chapter-list .chapter-play")!;
    expect(activeChapterButton.getAttribute("aria-current")).toBe("time");
    expect(activeChapterButton.textContent).toContain("…");
    expect(activeChapterButton.getAttribute("aria-label")).toBe("Buffering chapter First Chapter");
  });

  it("uses native excerpt position as an absolute source position for current-chapter selection", async () => {
    const chapter = { id: "native-candidate-chapter", title: "Middle section", startTime: 110, endTime: 130, confidence: "high" };
    const playbackRange = { parentTrackId: track.id, chapterId: chapter.id, sourceUrl: "https://source.test/audio", startTime: 100, endTime: 160, parentTitle: track.title };
    const rangedTrack = { ...track, id: `chapter:${track.id}:${chapter.id}`, playbackRange };
    const target = render({
      tracks: [rangedTrack], currentIndex: 0, chapters: [chapter], position: 20, chapterPosition: 120,
      activePlaybackTrack: rangedTrack,
    });
    const chapterButton = target.querySelector<HTMLButtonElement>(".chapter-list .chapter-play")!;
    expect(chapterButton.getAttribute("aria-current")).toBe("time");
    expect(chapterButton.getAttribute("aria-label")).toBe("Playing chapter Middle section");
    expect(chapterButton.textContent).toContain("♫");
  });

  it("keeps paused state tied to the selected queue occurrence", async () => {
    const target = render({ tracks: [track, { ...track, id: "queue-2" }], currentIndex: 1, paused: true });
    const rows = [...target.querySelectorAll<HTMLElement>(".queue-list article")];
    expect(rows.map(row => row.classList.contains("paused"))).toEqual([false, true]);
    expect(rows.map(row => row.classList.contains("current"))).toEqual([false, true]);
    expect(rows.map(row => row.querySelector(".track-index")?.textContent)).toEqual(["01", "♪"]);
    expect(rows[1].querySelector(".track-select")?.getAttribute("aria-label")).toBe("Paused Queued Track");
  });

  it("keeps chapter rows to play and More, with queue, download, and info in the menu", async () => {
    const chapter = { id: "chapter-1", title: "First Chapter", startTime: 0, endTime: 120, confidence: "high" };
    const onQueueChapter = vi.fn(), onDownloadChapter = vi.fn(), onInfoChapter = vi.fn();
    const onSeek = vi.fn();
    const target = render({
      chapters: [chapter], onQueueChapter, onDownloadChapter, onInfoChapter, onSeek,
    });
    const row = target.querySelector(".chapter-row")!;
    expect(row.querySelectorAll(":scope > button")).toHaveLength(1);
    const more = row.querySelector<HTMLElement>("summary")!;
    expect(more.getAttribute("aria-label")).toBe("More actions for chapter First Chapter");
    const chapterPlay = row.querySelector<HTMLButtonElement>("button")!;
    const contextKey = new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true });
    chapterPlay.dispatchEvent(contextKey); await tick();
    expect(contextKey.defaultPrevented).toBe(true);
    expect(onSeek).not.toHaveBeenCalled();
    [...more.closest("details")!.querySelectorAll<HTMLButtonElement>('.queue-more-menu button')].find(button => button.textContent?.trim() === "Add to queue")!.click();
    expect(onQueueChapter).toHaveBeenCalledWith(track, chapter, 0);
    await tick();
    const contextClick = new MouseEvent("contextmenu", { bubbles: true, cancelable: true });
    chapterPlay.dispatchEvent(contextClick);
    await tick();
    expect(contextClick.defaultPrevented).toBe(true);
    expect(onSeek).not.toHaveBeenCalled();
    more.closest("details")!.querySelector("dialog")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await tick();
    chapterPlay.click();
    expect(onSeek).toHaveBeenCalledExactlyOnceWith(chapter.startTime);
  });
});

describe("queue occurrence selection and movement",()=>{
  it("Ctrl and Shift selects without playback, then serializes keyboard movement",async()=>{
    const onPlay=vi.fn(),onMove=vi.fn(async()=>{});
    const target=render({tracks:[track,{...track}, {...track,id:"third"},{...track,id:"fourth"}],onPlay,onMove});await tick();
    const play=target.querySelectorAll<HTMLButtonElement>(".track-select");
    play[1]!.dispatchEvent(new MouseEvent("click",{bubbles:true,ctrlKey:true}));await tick();
    play[2]!.dispatchEvent(new MouseEvent("click",{bubbles:true,shiftKey:true}));await tick();
    expect(onPlay).not.toHaveBeenCalled();
    expect(target.querySelectorAll('[aria-pressed="true"].queue-drag-select')).toHaveLength(2);
    target.querySelectorAll<HTMLButtonElement>(".queue-drag-select")[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove.mock.calls).toEqual([[1,0],[2,1]]);
    expect(target.querySelectorAll<HTMLButtonElement>(".queue-drag-select")[0]!.getAttribute("aria-pressed")).toBe("true");
    expect(onPlay).not.toHaveBeenCalled();
  });
  it("waits for each reorder acknowledgement and ignores repeated keys while busy",async()=>{
    let finish!:()=>void;
    const onMove=vi.fn().mockImplementationOnce(()=>new Promise<void>(resolve=>{finish=resolve;})).mockResolvedValue(undefined);
    const target=render({tracks:[track,{...track},{...track,id:"third"}],onMove});await tick();
    const grips=target.querySelectorAll<HTMLButtonElement>(".queue-drag-select");
    grips[1]!.click();await tick();grips[2]!.dispatchEvent(new MouseEvent("click",{bubbles:true,shiftKey:true}));await tick();
    grips[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));await tick();
    expect(onMove.mock.calls).toEqual([[1,0]]);
    grips[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));await tick();
    expect(onMove).toHaveBeenCalledTimes(1);
    finish();for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove.mock.calls).toEqual([[1,0],[2,1]]);
  });
  it("dragging a duplicate occurrence moves only that occurrence",async()=>{
    const onMove=vi.fn(),onPlay=vi.fn();const target=render({tracks:[track,{...track},{...track,id:"third"}],onMove,onPlay});await tick();
    const grip=target.querySelectorAll<HTMLButtonElement>(".queue-drag-select")[1]!;
    grip.dispatchEvent(new Event("dragstart",{bubbles:true,cancelable:true}));await tick();
    target.querySelectorAll(".queue-list article")[0]!.dispatchEvent(new Event("drop",{bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove).toHaveBeenCalledExactlyOnceWith(1,0);expect(onPlay).not.toHaveBeenCalled();
  });
});


describe("queue keyboard focus after reorder",()=>{
  it.each([".queue-drag-select", ".chapter-play"])("keeps consecutive arrows on the selected duplicate occurrence via %s",async selector=>{
    const onMove=vi.fn(async()=>{}),onPlay=vi.fn();
    const row = selector === ".chapter-play" ? { ...track, playbackRange: {
      parentTrackId: "parent", chapterId: "one", parentTitle: "Live set", sourceUrl: track.sourceUrl, startTime: 65, endTime: 170,
    } } : track;
    const target=render({tracks:[row,row,{...track,id:"third"}],onMove,onPlay});await tick();
    const grip=target.querySelectorAll<HTMLButtonElement>(selector)[1]!;
    if (selector === ".queue-drag-select") grip.click();
    grip.focus();await tick();
    grip.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(document.activeElement).toBe(target.querySelectorAll(selector)[0]);
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove.mock.calls).toEqual([[1,0],[1,0]]);
    expect(document.activeElement).toBe(target.querySelectorAll(selector)[1]);
    expect(onPlay).not.toHaveBeenCalled();
  });
  it("stops a failed batch and permits a new selection without playback",async()=>{
    const onMove=vi.fn().mockRejectedValueOnce(new Error("fixture")).mockResolvedValue(undefined),onPlay=vi.fn();
    const target=render({tracks:[track,track,{...track,id:"third"}],onMove,onPlay});await tick();
    const grips=target.querySelectorAll<HTMLButtonElement>(".queue-drag-select");
    grips[1]!.click();grips[2]!.dispatchEvent(new MouseEvent("click",{bubbles:true,shiftKey:true}));await tick();
    grips[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove).toHaveBeenCalledTimes(1);
    expect(target.textContent).toContain("Could not finish moving queue tracks.");
    expect(target.querySelectorAll('.queue-drag-select[aria-pressed="true"]')).toHaveLength(0);
    grips[1]!.click();grips[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp",bubbles:true,cancelable:true}));
    for(let i=0;i<10;i++)await Promise.resolve();await tick();
    expect(onMove).toHaveBeenCalledTimes(2);expect(onPlay).not.toHaveBeenCalled();
  });
});


it("chains native revisions within one normal selected-block gesture",async()=>{
 const onMove=vi.fn().mockResolvedValueOnce({queueRevision:11}).mockResolvedValueOnce({queueRevision:12});
 const target=render({tracks:[track,track,track,track],queueRevision:10,onMove});await tick();
 const grips=target.querySelectorAll<HTMLButtonElement>('.queue-drag-select');grips[1]!.click();grips[2]!.dispatchEvent(new MouseEvent('click',{bubbles:true,shiftKey:true}));
 grips[1]!.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowUp',bubbles:true,cancelable:true}));
 for(let i=0;i<12;i++)await Promise.resolve();await tick();
 expect(onMove.mock.calls.map(call=>call[2])).toEqual([10,11]);expect(target.querySelector('[role="alert"]')).toBeNull();
});
it("stops a normal selected-block move on stale or missing native acknowledgement",async()=>{
 for(const acknowledgement of [undefined,{queueRevision:19}]){
  const onMove=vi.fn().mockResolvedValue(acknowledgement);const target=render({tracks:[track,track,track,track],queueRevision:10,onMove});await tick();
  const grips=target.querySelectorAll<HTMLButtonElement>('.queue-drag-select');grips[1]!.click();grips[2]!.dispatchEvent(new MouseEvent('click',{bubbles:true,shiftKey:true}));
  grips[1]!.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowUp',bubbles:true,cancelable:true}));for(let i=0;i<12;i++)await Promise.resolve();await tick();
  expect(onMove).toHaveBeenCalledTimes(1);expect(onMove.mock.calls[0]![2]).toBe(10);expect(target.querySelector('[role="alert"]')?.textContent).toContain('Could not finish');cleanup?.();cleanup=undefined;document.body.innerHTML='';
 }
});
it("uses captured native revision for overflow moves and surfaces an external stale rejection",async()=>{
 const onMove=vi.fn().mockRejectedValue(new Error('Queue revision changed before reorder'));const target=render({tracks:[track,track],queueRevision:10,onMove});await tick();
 const row=target.querySelectorAll<HTMLElement>('.queue-list article')[1]!;row.querySelector<HTMLElement>('summary')!.click();await tick();
 const buttons=row.querySelectorAll<HTMLButtonElement>('.queue-more-menu button');[...buttons].find(button=>button.textContent?.trim()==='Move up')!.click();for(let i=0;i<12;i++)await Promise.resolve();await tick();
 expect(onMove).toHaveBeenCalledExactlyOnceWith(1,0,10);expect(target.querySelector('[role="alert"]')?.textContent).toContain('Could not finish');
});

it("does not adopt an external revision between normal batch steps",async()=>{
 let nativeRevision=10;const onMove=vi.fn(async(_from:number,_to:number,expected:number)=>{if(expected!==nativeRevision)throw new Error('stale');nativeRevision++;const own={queueRevision:nativeRevision};nativeRevision++;return own;});
 const target=render({tracks:[track,track,track,track],queueRevision:10,onMove});await tick();const grips=target.querySelectorAll<HTMLButtonElement>('.queue-drag-select');grips[1]!.click();grips[2]!.dispatchEvent(new MouseEvent('click',{bubbles:true,shiftKey:true}));grips[1]!.dispatchEvent(new KeyboardEvent('keydown',{key:'ArrowUp',bubbles:true,cancelable:true}));for(let i=0;i<12;i++)await Promise.resolve();await tick();
 expect(onMove.mock.calls.map(call=>call[2])).toEqual([10,11]);expect(nativeRevision).toBe(12);expect(target.querySelector('[role="alert"]')?.textContent).toContain('Could not finish');
});

it("displays the chapter playable duration instead of the full parent duration",async()=>{
 const chapter={...track,durationSeconds:360,playbackRange:{parentTrackId:track.id,chapterId:'chapter',sourceUrl:track.sourceUrl,startTime:60,endTime:90,parentTitle:track.title}};
 const target=render({tracks:[chapter,{...track,durationSeconds:null},{...chapter,playbackRange:{...chapter.playbackRange,endTime:60}}]});await tick();
 const rows=target.querySelectorAll('.queue-list > article');expect(rows[0]!.querySelector('.track-duration')?.textContent).toBe('0:30');expect(rows[1]!.querySelector('.track-duration')).toBeNull();expect(rows[2]!.querySelector('.track-duration')).toBeNull();
});

 it.each(["button", "Delete"])("removes only selected queue occurrences using %s and preserves the current track", async method => {
   const onRemoveMany = vi.fn();
   const target = render({tracks:[track,track,track,track],currentIndex:1,onRemoveMany}); await tick();
   const grips = target.querySelectorAll<HTMLButtonElement>(".queue-drag-select");
   grips[1]!.click();
   grips[3]!.dispatchEvent(new MouseEvent("click",{bubbles:true,ctrlKey:true})); await tick();
   const clear = target.querySelector<HTMLButtonElement>(".clear-queue")!;
   expect(clear.textContent).toBe("Clear selection");
   expect(clear.classList.contains("secondary")).toBe(true);
   expect(clear.classList.contains("danger")).toBe(false);
   if (method === "button") {
     clear.click(); await tick();
     expect(onRemoveMany).not.toHaveBeenCalled();
     expect(grips[3]!.getAttribute("aria-pressed")).toBe("false");
     expect(document.activeElement).toBe(grips[3]);
     grips[3]!.click(); await tick();
     grips[3]!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); await tick();
     expect(grips[3]!.getAttribute("aria-pressed")).toBe("false");
     expect(onRemoveMany).not.toHaveBeenCalled();
     grips[1]!.click();
     grips[3]!.dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true })); await tick();
     target.querySelector<HTMLButtonElement>(".queue-selection .action-more")!.click(); await tick();
     [...target.querySelectorAll<HTMLButtonElement>(".queue-selection .selection-menu button")].find(button => button.textContent === "Remove from queue")!.click();
   }
   else grips[3]!.dispatchEvent(new KeyboardEvent("keydown",{key:"Delete",bubbles:true,cancelable:true}));
   await tick();
   expect(onRemoveMany).toHaveBeenCalledExactlyOnceWith([3]);
   expect(target.querySelector(".clear-queue")?.textContent).toBe("Clear queue");
 });

describe("queue replacement notice", () => {
  it("shows the Undo notice inside the panel, above the list, and forwards its actions", () => {
    const onUndoReplacement = vi.fn(), onDismissUndoNotice = vi.fn();
    const target = render({ undoNotice: { message: "Replaced 7 upcoming tracks from Album A.", canUndo: true }, onUndoReplacement, onDismissUndoNotice });
    const notice = target.querySelector<HTMLElement>(".queue-undo-notice")!;
    expect(notice.textContent).toContain("Replaced 7 upcoming tracks from Album A.");
    // In the panel's flow before the queued rows, so it cannot cover them.
    expect(notice.compareDocumentPosition(target.querySelector(".queue-list")!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    [...notice.querySelectorAll("button")].find(button => button.textContent === "Undo")!.click();
    expect(onUndoReplacement).toHaveBeenCalledOnce();
    notice.querySelector<HTMLButtonElement>('[aria-label="Dismiss notice"]')!.click();
    expect(onDismissUndoNotice).toHaveBeenCalledOnce();
  });
  it("omits Undo once the replacement can no longer be undone", () => {
    const target = render({ undoNotice: { message: "Replaced 3 upcoming tracks.", canUndo: false } });
    expect([...target.querySelectorAll(".queue-undo-notice button")].map(button => button.textContent)).toEqual(["×"]);
  });
});

it("keeps selection separate from play on a shared row", async () => {
  const onPlay = vi.fn();
  const target = render({ tracks: [track, { ...track, id: "second", album: "Next Album" }], onPlay });
  await tick();
  const row = target.querySelector<HTMLElement>('article[data-queue-index="1"]')!;
  const play = row.querySelector<HTMLButtonElement>(".track-select")!;
  expect(play.textContent).toContain("Next Album");
  play.dispatchEvent(new MouseEvent("click", { ctrlKey: true, bubbles: true }));
  await tick();
  expect(onPlay).not.toHaveBeenCalled();
  expect(row.querySelector(".queue-drag-select")?.getAttribute("aria-pressed")).toBe("true");
  play.click();
  expect(onPlay).toHaveBeenCalledWith(1);
});

it("keeps phone queue tools in the menu and toggles occurrences without playing in selection mode", async () => {
  const onPlay = vi.fn();
  const target = render({ phone: true, inline: true, tracks: [track, track, track], onPlay });
  await tick();
  expect(target.querySelector(".queue-header")).toBeNull(); // the count shares the filter row on the inline phone queue
  expect(target.querySelector(".list-header .queue-count")?.textContent).toContain("3 tracks");
  expect(target.querySelector(".close, .queue-selection, .clear-queue")).toBeNull();
  target.querySelector<HTMLButtonElement>(".queue-tools-toggle")!.click();
  await tick();
  const menu = target.querySelector("dialog")!;
  // The download filter lives in the shared Sort & filter panel, not in the queue tools menu.
  expect(menu.querySelector(".download-filter")).toBeNull();
  expect(menu.querySelector<HTMLButtonElement>(".clear-queue.danger")?.disabled).toBe(false);
  [...menu.querySelectorAll("button")].find(b => b.textContent === "Select")!.click();
  await tick();
  const rows = target.querySelectorAll<HTMLButtonElement>(".track-select");
  rows[1]!.click();
  rows[2]!.click();
  await tick();
  expect(target.querySelector(".queue-selection")?.textContent).toContain("2 selected");
  expect(onPlay).not.toHaveBeenCalled();
  target.querySelector<HTMLButtonElement>(".queue-selection .cancel-selection")!.click();
  await tick();
  expect(target.querySelector(".queue-selection")).toBeNull();
  rows[1]!.click();
  expect(onPlay).toHaveBeenCalledWith(1);
});

it("looks up the cover of a phone queue song that carries none", async () => {
  const cover = "https://cdn-images.dzcdn.net/images/cover/a/500x500.jpg";
  const calls: unknown[] = [];
  const previous = transport();
  setTransport({ ...previous, capabilities: () => previous.capabilities(), assetUrl: (url: string) => url, listen: async () => () => {},
    call: async (command: string, args: unknown) => { calls.push([command, args]); return cover; } } as never);
  try {
    const target = render({ phone: true, inline: true, tracks: [{ ...track, id: "mb", provider: "musicbrainz", providerId: "mb", title: "Antes de huir", artist: "Natalia Lafourcade", artworkUrl: null, provenance: {} }] });
    await vi.waitFor(() => expect(target.querySelector<HTMLImageElement>(".row-art img")?.src).toBe(cover));
    expect(calls).toEqual([["lookup_recording_artwork", { artist: "Natalia Lafourcade", title: "Antes de huir" }]]);
  } finally { setTransport(previous); }
});

describe("queue pause marker", () => {
  it("marks the keyboard-selected occurrence and moves the indicator with a duplicate through reorder", async () => {
    const onPauseAfterEntry = vi.fn();
    const props = proxy({
      tracks: [track, track, track], entryIds: ["current", "copy-one", "copy-two"],
      canMarkCurrentPause: true, pauseAfterEntryId: "copy-one", onPauseAfterEntry,
      currentIndex: 0, position: 0, repeatMode: "off", shuffleEnabled: false,
      onClose: vi.fn(), onPlay: vi.fn(), onMove: vi.fn(), onRemove: vi.fn(), onSeek: vi.fn(),
      onToggleShuffle: vi.fn(), onCycleRepeat: vi.fn(),
    });
    const target = document.createElement("div");
    document.body.append(target);
    const instance = mount(PlaybackQueuePanel, { target, props });
    cleanup = () => unmount(instance);
    await tick();
    const marker = '[aria-label="Pause after this track"]';
    const row = (index: number) => target.querySelector<HTMLElement>(`article[data-queue-index="${index}"]`)!;
    expect(row(1).querySelector(marker)).not.toBeNull();
    expect(row(2).querySelector(marker)).toBeNull();
    row(2).querySelector("button.track-select")!.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true }));
    await tick();
    document.querySelector<HTMLButtonElement>('button[data-action="pauseAfter"]')!.click();
    expect(onPauseAfterEntry).toHaveBeenCalledWith("copy-two");
    props.pauseAfterEntryId = "copy-two";
    props.entryIds = ["current", "copy-two", "copy-one"];
    await tick();
    expect(row(1).querySelector(marker)).not.toBeNull();
    expect(row(2).querySelector(marker)).toBeNull();
  });

  it("offers marking for an unplayed shuffled occurrence above the current row", async () => {
    const onPauseAfterEntry = vi.fn();
    const target = render({ tracks: [track, track, track], entryIds: ["played", "next", "current"],
      currentIndex: 2, shuffleEnabled: true, pauseAfterUpcomingEntryIds: ["next"], onPauseAfterEntry });
    await tick();
    const upcoming = target.querySelector<HTMLButtonElement>('article[data-queue-index="1"] button.track-select')!;
    upcoming.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true }));
    await tick();
    document.querySelector<HTMLButtonElement>('button[data-action="pauseAfter"]')!.click();
    expect(onPauseAfterEntry).toHaveBeenCalledWith("next");
  });

  it("offers cancellation outside the current queue page and hides marking an indefinite station", async () => {
    const onPauseAfterEntry = vi.fn();
    const station = { ...radioTrack, provenance: { sourceKind: "radio" } };
    const target = render({ phone: true, hostActions: false, tracks: [station, track], entryIds: ["station", "song"],
      pauseAfterEntryId: "off-page", onPauseAfterEntry });
    await tick();
    expect(target.querySelector(".queue-pause-marker")?.textContent).toContain("Pause after a queued track");
    target.querySelector<HTMLButtonElement>('button[aria-label="Cancel pause marker"]')!.click();
    expect(onPauseAfterEntry).toHaveBeenCalledWith(null);
    target.querySelector<HTMLElement>('article[data-queue-index="0"] summary')!.click();
    await tick();
    expect(document.querySelector('button[data-action="pauseAfter"]')).toBeNull();
    target.querySelector<HTMLElement>('article[data-queue-index="1"] summary')!.click();
    await tick();
    document.querySelector<HTMLButtonElement>('button[data-action="pauseAfter"]')!.click();
    expect(onPauseAfterEntry).toHaveBeenLastCalledWith("song");
  });
});
