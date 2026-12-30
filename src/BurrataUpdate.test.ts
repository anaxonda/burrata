// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import { findSettings } from "./lib/settings-search";
const { call, capabilities, inAndroidApp } = vi.hoisted(() => ({call: vi.fn(), capabilities: vi.fn(), inAndroidApp: vi.fn()}));
vi.mock("./lib/api", () => ({call, capabilities}));
vi.mock("./lib/android-app", () => ({inAndroidApp}));
// @ts-expect-error Use the same runtime for onMount.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import BurrataUpdate from "./BurrataUpdate.svelte";

const notice = {enabled:true,version:"0.1.69",tag:"v0.1.69"};
let component: ReturnType<typeof mount>;
afterEach(() => { unmount(component); vi.useRealTimers(); vi.resetAllMocks(); document.body.innerHTML = ""; });
async function render(caps: object, status: (typeof notice & {retryAfterMs?: number}) | null | Error = notice) {
  capabilities.mockReturnValue(caps);
  if (status instanceof Error) call.mockRejectedValueOnce(status);
  else call.mockResolvedValueOnce(status);
  component = mount(BurrataUpdate, {target: document.body});
  await tick(); await tick();
}
function button(label:string) {
  return [...document.querySelectorAll("button")].find(b => b.textContent?.trim() === label)!;
}

it("shows the server notice, opens its tag and hides only that version", async () => {
  await render({web:true});
  expect(call).toHaveBeenCalledWith("burrata_update_status");
  expect(document.body.textContent).toContain("Burrata 0.1.69 is available on this server");
  call.mockResolvedValueOnce(undefined);
  button("What's new").click();
  expect(call).toHaveBeenCalledWith("open_external_url",{url:"https://github.com/anaxonda/burrata/releases/tag/v0.1.69"});
  call.mockResolvedValueOnce({...notice,version:null,tag:null});
  button("Hide").click();
  await tick(); await tick();
  expect(call).toHaveBeenCalledWith("burrata_update",{action:"hide",version:"0.1.69"});
  expect(document.body.textContent).not.toContain("0.1.69");
});

it("finds the local setting and keeps the one-minute pause across toggles", async () => {
  vi.useFakeTimers();
  inAndroidApp.mockReturnValue(true);
  await render({web:true,embedded:true});
  expect(document.body.textContent).not.toContain("on this server");
  expect(document.querySelector("a")?.href).toBe("https://github.com/anaxonda/burrata/releases/tag/v0.1.69");
  const result = findSettings("Burrata versions",true)[0];
  const toggle = document.getElementById(result.target)!.querySelector("input")!;
  expect(toggle.checked).toBe(true);
  call.mockResolvedValueOnce(notice);
  button("Check now").click();
  await tick(); await tick();
  expect(call).toHaveBeenCalledWith("burrata_update",{action:"check"});
  call.mockResolvedValueOnce({enabled:false,version:null,tag:null});
  toggle.click();
  await tick(); await tick();
  expect(call).toHaveBeenCalledWith("burrata_update",{action:"disable"});
  expect(toggle.checked).toBe(false);
  expect(button("Check now").disabled).toBe(true);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(button("Check now").disabled).toBe(false);
  call.mockResolvedValueOnce({...notice,enabled:false});
  button("Check now").click();
  await tick(); await tick();
  expect(call).toHaveBeenLastCalledWith("burrata_update",{action:"check"});
  expect(document.body.textContent).toContain("Burrata 0.1.69 is available");
  expect(toggle.checked).toBe(false);
});

it("does not ask for status in guest sessions", async () => {
  await render({web:true,guest:true});
  expect(call).not.toHaveBeenCalled();
  expect(document.querySelector("input")).toBeNull();
});

it.each([null, new Error("offline")])("shows unavailable status and refreshes on focus (%s)", async status => {
  await render({}, status);
  expect(document.querySelector("input")).toBeNull();
  expect(document.body.textContent).toContain("Update status unavailable.");
  call.mockResolvedValueOnce({enabled:true,version:null,tag:null});
  window.dispatchEvent(new Event("focus"));
  await tick(); await tick();
  expect(document.querySelector("input")?.checked).toBe(true);
  call.mockResolvedValueOnce(notice);
  window.dispatchEvent(new Event("focus"));
  await tick(); await tick();
  expect(document.body.textContent).toContain("Burrata 0.1.69 is available");
});

it("distinguishes a current version from a failed check", async () => {
  vi.useFakeTimers();
  await render({});
  call.mockResolvedValueOnce({enabled:true,version:null,tag:null});
  button("Check now").click();
  await tick(); await tick();
  expect(document.body.textContent).toContain("You have the latest version.");
  await vi.advanceTimersByTimeAsync(60_000);
  call.mockRejectedValueOnce(new Error("offline"));
  button("Check now").click();
  await tick(); await tick();
  expect(document.body.textContent).toContain("Could not check. Try again later.");
  expect(document.body.textContent).not.toContain("You have the latest version.");
});

it("restores the remaining minute on remount", async () => {
  vi.useFakeTimers();
  await render({});
  call.mockResolvedValueOnce(notice);
  button("Check now").click();
  await tick(); await tick();
  await unmount(component);
  await vi.advanceTimersByTimeAsync(30_000);
  await render({}, {...notice, retryAfterMs: 30_000});
  expect(button("Check now").disabled).toBe(true);
  await vi.advanceTimersByTimeAsync(29_999);
  expect(button("Check now").disabled).toBe(true);
  await vi.advanceTimersByTimeAsync(1);
  expect(button("Check now").disabled).toBe(false);
  await unmount(component);
  await render({}, {...notice, retryAfterMs: 0});
  expect(button("Check now").disabled).toBe(false);
});

it.each([{code:"RATE_LIMITED"}, "Wait a minute between checks."])("handles a check from another window (%s)", async failure => {
  vi.useFakeTimers();
  await render({});
  call.mockRejectedValueOnce(failure).mockResolvedValueOnce({...notice, retryAfterMs: 5000});
  button("Check now").click();
  await vi.advanceTimersByTimeAsync(0);
  expect(document.body.textContent).toContain("Wait a minute between checks.");
  expect(document.body.textContent).not.toContain("Could not check");
  await vi.advanceTimersByTimeAsync(5000);
  expect(button("Check now").disabled).toBe(false);
});
