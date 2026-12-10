// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
vi.mock("./lib/api", () => ({ call: vi.fn(async () => undefined) }));
import { call } from "./lib/api";
import NoteBody from "./NoteBody.svelte";

afterEach(() => { document.body.innerHTML = ""; vi.clearAllMocks(); });

it("renders the markdown subset as elements and never injects HTML or images", async () => {
  const body = "**bold** *it* <img src=x onerror=alert(1)> <script>x</script> ![i](https://e.test/a.png)\n\n- one\n- [two](https://a.test/p)\n\n[bad](javascript:alert(1))";
  const instance = mount(NoteBody, { target: document.body, props: { body } });
  await tick();
  expect(document.querySelector("strong")?.textContent).toBe("bold");
  expect(document.querySelector("em")?.textContent).toBe("it");
  expect(document.querySelectorAll("li")).toHaveLength(2);
  expect(document.querySelector("img")).toBeNull();
  expect(document.querySelector("script")).toBeNull();
  expect([...document.querySelectorAll("a")].map(link => link.getAttribute("href"))).toEqual(["https://e.test/a.png", "https://a.test/p"]);
  expect(document.body.textContent).toContain("<img src=x onerror=alert(1)>");
  expect(document.body.textContent).toContain("[bad](javascript:alert(1))");
  await unmount(instance);
});

it("opens links through the app link handler instead of navigating", async () => {
  const instance = mount(NoteBody, { target: document.body, props: { body: "[site](https://a.test/x)" } });
  await tick();
  const event = new MouseEvent("click", { bubbles: true, cancelable: true });
  document.querySelector("a")!.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
  expect(call).toHaveBeenCalledWith("open_external_url", { url: "https://a.test/x" });
  await unmount(instance);
});
