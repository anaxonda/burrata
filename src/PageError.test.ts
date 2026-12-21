// @vitest-environment jsdom
// @ts-expect-error Use Svelte's browser runtime for direct component mounting.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
import PageError from "./PageError.svelte";
import EmptyState from "./EmptyState.svelte";

let component: ReturnType<typeof mount> | undefined;
afterEach(() => { if (component) unmount(component); component = undefined; document.body.innerHTML = ""; });

it("renders the one page error: an alert with the message, detail and a Retry that calls back", async () => {
  const retry = vi.fn();
  component = mount(PageError, { target: document.body, props: { message: "Could not load this list.", detail: "database is locked", onRetry: retry } });
  await tick();
  const alert = document.querySelector('[role="alert"]')!;
  expect(alert.querySelector(".page-error-message")?.textContent).toBe("Could not load this list.");
  expect(alert.querySelector(".page-error-detail")?.textContent).toBe("database is locked");
  alert.querySelector<HTMLButtonElement>("button")!.click();
  expect(retry).toHaveBeenCalledTimes(1);
});

it("omits Retry when there is no handler", async () => {
  component = mount(PageError, { target: document.body, props: { message: "Nope" } });
  await tick();
  expect(document.querySelector("button")).toBeNull();
});

it("renders the one empty state with an icon, one line and a hint; icon can be turned off", async () => {
  component = mount(EmptyState, { target: document.body, props: { title: "Nothing here", hint: "Add something.", icon: "search" } });
  await tick();
  expect(document.querySelector(".empty-state .empty-icon")).not.toBeNull();
  expect(document.querySelector(".empty-title")?.textContent).toBe("Nothing here");
  expect(document.querySelector(".empty-hint")?.textContent).toBe("Add something.");
  unmount(component); document.body.innerHTML = "";
  component = mount(EmptyState, { target: document.body, props: { title: "Loading…", icon: "none" } });
  await tick();
  expect(document.querySelector(".empty-icon")).toBeNull();
});

it("never shows a raw exception", async () => {
  component = mount(PageError, { target: document.body, props: { message: "WebCallError: Java exception was thrown" } });
  await tick();
  expect(document.querySelector(".page-error-message")?.textContent).toBe("Android could not do that. Restart Burrata and try again.");
});
