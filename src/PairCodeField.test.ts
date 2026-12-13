// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import PairCodeField from "./PairCodeField.svelte";
import { pairLink, typedDigits } from "./lib/pairing-code";

let destroy: (() => void) | undefined;
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; });
async function settle() { for (let i = 0; i < 6; i++) await Promise.resolve(); await new Promise((r) => setTimeout(r, 0)); await tick(); }
function render(props: Record<string, unknown>) {
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(PairCodeField, { target, props });
  destroy = () => unmount(instance);
  return target;
}
async function type(target: HTMLElement, text: string) {
  const input = target.querySelector<HTMLInputElement>("input")!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  return input;
}

describe("typed pairing numbers", () => {
  it("keeps digits only, at most eight", () => {
    expect(typedDigits("12ab34 56-78 99")).toBe("12345678");
    expect(typedDigits("abc")).toBe("");
  });
  it("builds the app link the pinned pairing path takes", () => {
    expect(pairLink("https://192.168.1.5:8787", "12345678", "AB12")).toBe("burrata://pair?address=https%3A%2F%2F192.168.1.5%3A8787&code=12345678&fp=AB12");
  });
});

describe("PairCodeField", () => {
  it("hands a pasted link to onLink instead of searching for the digits in its address", async () => {
    const onComplete = vi.fn();
    const onLink = vi.fn();
    const target = render({ onComplete, onLink });
    const link = "burrata://pair?address=https%3A%2F%2F100.74.67.100%3A18887&code=ABCDEFGH&fp=SHA256%3AAB";
    const input = await type(target, link);
    expect(onComplete).not.toHaveBeenCalled();
    expect(onLink).toHaveBeenCalledExactlyOnceWith(link);
    expect(input.value).toBe("");
  });

  it("is a numeric field and pairs as soon as the eighth digit is typed", async () => {
    const onComplete = vi.fn();
    const target = render({ onComplete });
    const input = target.querySelector<HTMLInputElement>("input")!;
    expect(input.inputMode).toBe("numeric");
    expect(input.getAttribute("autocomplete")).toBe("one-time-code");
    await type(target, "1234567");
    expect(onComplete).not.toHaveBeenCalled();
    await type(target, "1234 5678");
    expect(onComplete).toHaveBeenCalledExactlyOnceWith("12345678");
    // Ready for another try.
    expect(input.value).toBe("");
  });
  it("refuses letters and symbols as they are typed", async () => {
    const onComplete = vi.fn();
    const target = render({ onComplete });
    const input = await type(target, "12ab-34");
    expect(input.value).toBe("1234");
    expect(onComplete).not.toHaveBeenCalled();
  });
  it("empties after a failure and does not start a second pairing while one runs", async () => {
    let release: () => void = () => {};
    const onComplete = vi.fn(() => new Promise<void>((resolve, reject) => { release = () => reject(new Error("wrong")); }));
    const target = render({ onComplete });
    const input = await type(target, "87654321");
    expect(input.disabled).toBe(true);
    release();
    await settle().catch(() => {});
    await settle();
    expect(input.value).toBe("");
    expect(onComplete).toHaveBeenCalledTimes(1);
  });
});
