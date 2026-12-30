// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import AiMatchingSettings from "./AiMatchingSettings.svelte";
// @ts-expect-error Exercise parent prop updates with Svelte's reactive proxy.
import { proxy } from "../node_modules/svelte/src/internal/client/proxy.js";

it("takes a custom time by keyboard and shows every correction", async () => {
  const target = document.createElement("div"); document.body.append(target);
  const props = proxy({ issue: "AI matching couldn't help: your AI key is missing or invalid.", connected: true, value: { enabled: true, ask: "asNeeded", askAfterSeconds: 8, playAfterSeconds: 10 }, onConnect: () => {},
    onchange: (value: unknown) => { props.value = value; } });
  const instance = mount(AiMatchingSettings, { target, props });
  const choose = async (id: string, label: string) => {
    target.querySelector<HTMLButtonElement>(`#${id}`)!.click(); await tick();
    [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent?.includes(label))!.click(); await tick(); await tick();
  };
  const field = () => target.querySelector<HTMLInputElement>('[aria-label="Start AI matching, seconds"]')!;
  const type = async (text: string) => {
    field().value = text;
    field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); await tick(); await tick();
  };
  try {
    expect(target.querySelector(".setting-row-text")?.textContent).toContain(props.issue);
    expect(target.querySelector(".setting-row-text")?.textContent).toContain("Sending song details and search results to your AI service may cost money.");
    expect(target.textContent).toContain("ask once about the next song in the last 30 seconds if there’s no clear match");
    expect(target.textContent).toContain("Automatic Soulseek downloads may use an AI suggestion when no file matches.");
    expect(target.querySelector(".setting-row-text")?.textContent).toContain("Sending song details and search results to your AI service may cost money. Results can include Bandcamp and music server titles, upload descriptions, and Soulseek file and album folder names.");
    expect(target.textContent).not.toContain("50 a day");
    expect(field()).toBeNull();
    await choose("ai-matching-ask-setting", "Custom…");
    expect(document.activeElement).toBe(field());
    expect(target.textContent).toContain("1 to 25 seconds");
    await type("7");
    expect(props.value).toMatchObject({ ask: "afterSeconds", askAfterSeconds: 7, playAfterSeconds: 10 });
    for (const [text, seconds] of [["", 7], ["0", 1], ["-5", 1], ["99", 25]] as const) {
      await type(text);
      expect(props.value).toMatchObject({ ask: "afterSeconds", askAfterSeconds: seconds });
      expect(target.querySelector(".seconds-note")!.textContent).toContain(String(seconds));
    }
    expect(props.value.playAfterSeconds).toBe(25);
    expect(target.textContent).toContain("can't play before AI matching starts");
    await choose("ai-matching-ask-setting", "Right away if nothing fits");
    expect(props.value.ask).toBe("asNeeded");
    expect(field()).toBeNull();
  } finally { await unmount(instance); target.remove(); }
});
