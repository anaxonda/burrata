// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Svelte browser runtime.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
const caps = vi.hoisted(() => ({ value: { web: true } as Record<string, unknown> }));
vi.mock("./lib/api", () => ({ capabilities: () => caps.value }));
import InstallApp from "./InstallApp.svelte";
import { sharedInstallPrompt } from "./lib/install-app";

let cleanup: (() => void) | undefined;
afterEach(() => { cleanup?.(); document.body.innerHTML = ""; caps.value = { web: true }; });
const show = async () => { const i = mount(InstallApp, { target: document.body }); cleanup = () => unmount(i); await tick(); };

it("shows the Install button after Chrome offers the prompt, then asks Chrome", async () => {
  sharedInstallPrompt();
  await show();
  expect(document.body.textContent).not.toContain("Install Burrata");
  const prompt = vi.fn().mockResolvedValue(undefined);
  window.dispatchEvent(Object.assign(new Event("beforeinstallprompt", { cancelable: true }), { prompt, userChoice: Promise.resolve({ outcome: "accepted" }) }));
  await tick();
  const button = document.querySelector<HTMLButtonElement>("button")!;
  expect(button.textContent).toBe("Install Burrata");
  button.click();
  await vi.waitFor(() => expect(prompt).toHaveBeenCalled());
});

it("is hidden inside the desktop app", async () => {
  caps.value = { web: true, tauri: true };
  await show();
  expect(document.body.innerHTML).not.toContain("Install");
});
