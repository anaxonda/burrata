// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime.
import { mount, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
import ConflictTexts from "./ConflictTexts.svelte";
import { call } from "./lib/api";
vi.mock("./lib/api", () => ({ call: vi.fn() }));
// @ts-expect-error Use Svelte browser runtime for lifecycle hooks.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));

it("loads one complete saved version only on request and replaces it on navigation", async () => {
  const texts = ["α".repeat(8000), "β".repeat(4000)];
  const useText = vi.fn();
  vi.mocked(call).mockResolvedValueOnce({ text: texts[0] }).mockResolvedValueOnce({ text: texts[1] });
  const instance = mount(ConflictTexts, { target: document.body, props: { count: 2, domain: "note", recordId: "id", useText } });
  try {
    expect(call).not.toHaveBeenCalled();
    document.querySelector("summary")!.click();
    for (const [index, text] of texts.entries()) {
      if (index) document.querySelector<HTMLButtonElement>(".next")!.click();
      await vi.waitFor(() => expect(document.querySelector("pre")?.textContent).toEqual(text));
      expect(document.querySelectorAll("pre")).toHaveLength(1);
      expect(call).toHaveBeenLastCalledWith("notes_get", { args: { conflictDomain: "note", recordId: "id", versionIndex: index } });
      document.querySelector<HTMLButtonElement>(".use")!.click();
    }
    expect(useText.mock.calls).toEqual(texts.map(text => [text]));
  } finally {
    await unmount(instance);
  }
});
