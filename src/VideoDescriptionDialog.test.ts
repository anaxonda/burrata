// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { expect, it, vi } from "vitest";
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import VideoDescriptionDialog from "./VideoDescriptionDialog.svelte";
import { handleHostBack, installBackStack, uninstallPageHistory } from "./lib/back-stack";

it("closes on the Android Back gesture", async () => {
  installBackStack({ canGoBack: () => false, goBack: () => {} });
  const onClose = vi.fn();
  const view = mount(VideoDescriptionDialog, { target: document.body, props: { title: "Song", text: "About", onClose } });
  await tick();
  expect(handleHostBack()).toBe(true);
  expect(onClose).toHaveBeenCalledOnce();
  await unmount(view);
  uninstallPageHistory();
});
