// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
import ConflictTexts from "./ConflictTexts.svelte";
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

it("shows complete saved versions and lets the editor adopt either one", async () => {
  const texts = ["α".repeat(8000), "β".repeat(4000)];
  const useText = vi.fn();
  const instance = mount(ConflictTexts, { target: document.body, props: { texts, useText } });
  try {
    expect([...document.querySelectorAll("pre")].map(node => node.textContent)).toEqual(texts);
    for (const button of document.querySelectorAll("button")) button.click();
    expect(useText.mock.calls).toEqual(texts.map(text => [text]));
  } finally {
    await unmount(instance);
  }
});
