// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PhoneTabs from "./PhoneTabs.svelte";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); cleanup = undefined; document.body.innerHTML = ""; });
function render(props: Record<string, unknown>) {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PhoneTabs, { target, props: props as never });
  cleanup = () => unmount(instance);
  return target;
}

describe("PhoneTabs", () => {
  it("offers Home, Search, Library, Radio and More and reports the tapped tab", async () => {
    const onSelect = vi.fn();
    const target = render({ active: "library", onSelect });
    await tick();
    const labels = [...target.querySelectorAll("button")].map(button => button.getAttribute("aria-label"));
    expect(labels).toEqual(["Home", "Search", "Library", "Radio", "More"]);
    target.querySelector<HTMLButtonElement>('[aria-label="Radio"]')!.click();
    expect(onSelect).toHaveBeenCalledWith("radio");
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("Library");
  });

  it("marks More current while its sheet is open instead of the page tab, and shows the update badge", async () => {
    const target = render({ active: "library", moreOpen: true, badge: true, onSelect: vi.fn() });
    await tick();
    expect(target.querySelector('[aria-current="page"]')?.getAttribute("aria-label")).toBe("More");
    expect(target.querySelector(".phone-tab-badge")).not.toBeNull();
  });
});
