// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Svelte's internal browser runtime has no public declarations.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import FallbackSettings from "./FallbackSettings.svelte";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; vi.restoreAllMocks(); });
async function settle() { for (let i = 0; i < 5; i++) await Promise.resolve(); await tick(); }

const sources = [
  { id: "youtube", name: "YouTube" },
  { id: "soundcloud", name: "SoundCloud" },
  { id: "bandcamp", name: "Bandcamp", canLead: false },
  { id: "monochrome", name: "Monochrome" },
];

function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(FallbackSettings, { target, props: { label: "Playback", sources, ...props } as never });
  destroy = () => unmount(instance);
  return target;
}
const order = (target: HTMLElement) => [...target.querySelectorAll<HTMLElement>(".source-order-item:not(.off)")].map(item => item.dataset.source);
const button = (target: HTMLElement, label: string) => target.querySelector<HTMLButtonElement>(`[aria-label="${label}"]`)!;

describe("FallbackSettings source order", () => {
  it("shows the preferred source first, then enabled fallbacks, and persists reordering", async () => {
    const onchange = vi.fn();
    const target = render({ primary: "youtube", fallbackEnabled: true, fallback: ["soundcloud", "bandcamp"], onchange });
    await settle();
    expect(order(target)).toEqual(["youtube", "soundcloud", "bandcamp"]);
    expect([...target.querySelectorAll<HTMLElement>(".source-order-item.off")].map(item => item.dataset.source)).toEqual(["monochrome"]);

    button(target, "Move SoundCloud up").click();
    expect(onchange).toHaveBeenLastCalledWith("soundcloud", true, ["youtube", "bandcamp"]);
    button(target, "Move SoundCloud down").click();
    expect(onchange).toHaveBeenLastCalledWith("youtube", true, ["bandcamp", "soundcloud"]);

    target.querySelector<HTMLInputElement>('[aria-label="Use Monochrome for playback"]')!.click();
    expect(onchange).toHaveBeenLastCalledWith("youtube", true, ["soundcloud", "bandcamp", "monochrome"]);
  });

  it("never lets a fallback-only source lead and keeps one leading source enabled", async () => {
    const onchange = vi.fn();
    const target = render({ primary: "youtube", fallbackEnabled: true, fallback: ["bandcamp"], onchange });
    await settle();
    expect(button(target, "Move Bandcamp up").disabled).toBe(true);
    expect(button(target, "Move YouTube down").disabled).toBe(true);
    expect(target.querySelector<HTMLInputElement>('[aria-label="Use YouTube for playback"]')!.disabled).toBe(true);
  });

  it("turns fallback off when only the preferred source remains and keeps the remembered order", async () => {
    const onchange = vi.fn();
    const target = render({ primary: "monochrome", fallbackEnabled: true, fallback: ["youtube"], onchange });
    await settle();
    target.querySelector<HTMLInputElement>('[aria-label="Use YouTube for playback"]')!.click();
    expect(onchange).toHaveBeenLastCalledWith("monochrome", false, ["youtube"]);
  });

  it("ignores the stored fallback order while fallback is off", async () => {
    const target = render({ primary: "soundcloud", fallbackEnabled: false, fallback: ["youtube", "bandcamp"], onchange: vi.fn() });
    await settle();
    expect(order(target)).toEqual(["soundcloud"]);
    expect(target.querySelector<HTMLInputElement>('[aria-label="Use SoundCloud for playback"]')!.disabled).toBe(true);
  });
});
