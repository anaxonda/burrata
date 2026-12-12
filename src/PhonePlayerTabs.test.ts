// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { createRawSnippet, mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PhonePlayerTabs from "./PhonePlayerTabs.svelte";

it("selects inline panels, moves focus with arrows and collapses the active tab", async () => {
  const select = vi.fn();
  const instance = mount(PhonePlayerTabs, { target: document.body, props: { active: "queue", select,
    children: createRawSnippet(() => ({ render: () => "<span>Queued song</span>" })) } });
  try {
    await tick();
    const tabs = document.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    expect([...tabs].map(tab => tab.textContent)).toEqual(["Queue", "Lyrics", "Track info"]);
    expect(document.querySelector('[role="tabpanel"]')?.textContent).toContain("Queued song");
    tabs[0]!.click();
    expect(select).toHaveBeenLastCalledWith(null);
    tabs[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    expect(document.activeElement).toBe(tabs[1]);
    expect(select).toHaveBeenLastCalledWith("lyrics");
    tabs[2]!.click();
    expect(select).toHaveBeenLastCalledWith("info");
  } finally { await unmount(instance); }
});
