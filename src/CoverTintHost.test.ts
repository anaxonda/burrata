// @vitest-environment jsdom
// @ts-expect-error Svelte browser runtime.
import { mount, unmount, flushSync, tick } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import CoverTintHost from "./CoverTintHost.svelte";

vi.mock("./lib/cover-palette", async orig => ({ ...(await orig<typeof import("./lib/cover-palette")>()), loadCoverPalette: async () => ({ accent: "#ef6a73", accentLight: "#a3202c", tint: "#fff", tintLight: "#000", deep: "#2a0f12", blurUrl: null, luma: 0.2 }) }));
let app: any = null;
afterEach(() => { if (app) unmount(app); app = null; document.body.innerHTML = ""; });
async function setup(props: { mode: "fullscreen" | "everywhere" | "off"; fullscreen: boolean }) {
  document.body.innerHTML = '<div class="app-shell"><div id="t"></div></div>';
  app = mount(CoverTintHost, { target: document.getElementById("t")!, props: { url: "data:x", light: false, ...props } });
  flushSync(); await tick(); await new Promise(r => setTimeout(r, 0)); flushSync();
  return document.querySelector<HTMLElement>(".app-shell")!;
}
it("sets the custom properties in full screen with the default setting", async () => {
  const shell = await setup({ mode: "fullscreen", fullscreen: true });
  expect(shell.classList.contains("cover-tint")).toBe(true);
  expect(shell.style.getPropertyValue("--cover-accent")).toMatch(/^#/);
  expect(shell.style.getPropertyValue("--cover-glass")).toContain("rgb(");
});
it("does not tint outside full screen with the default setting, nor when off", async () => {
  let shell = await setup({ mode: "fullscreen", fullscreen: false });
  expect(shell.classList.contains("cover-tint")).toBe(false); expect(shell.style.getPropertyValue("--cover-accent")).toBe("");
  unmount(app!); app = null;
  shell = await setup({ mode: "off", fullscreen: true });
  expect(shell.classList.contains("cover-tint")).toBe(false);
});
it("Everywhere tints outside full screen", async () => {
  const shell = await setup({ mode: "everywhere", fullscreen: false });
  expect(shell.classList.contains("cover-tint")).toBe(true);
});
it("puts the tint back when the app rewrites the shell's style attribute (otherwise the chrome falls back to the dark default glass)", async () => {
  const shell = await setup({ mode: "fullscreen", fullscreen: true });
  const glass = shell.style.getPropertyValue("--cover-glass");
  expect(glass).toContain("rgb(");
  shell.setAttribute("style", "--player-height: 96px;"); // what a reactive style={...} on the shell does
  await Promise.resolve(); await new Promise(r => setTimeout(r, 0));
  expect(shell.style.getPropertyValue("--cover-glass")).toBe(glass);
  expect(shell.style.getPropertyValue("--player-height")).toBe("96px");
  expect(shell.classList.contains("cover-tint")).toBe(true);
});
