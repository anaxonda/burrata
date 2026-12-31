import { mount, unmount } from "svelte";
import NpTimingMenu from "./NpTimingMenu.svelte";
import { TIMING_MENU, type TimingMenu } from "./lib/timing-menu";

// Mount the real timing menu for panel clock and storage tests.
// App.integration exercises opening, closing and switching entry points.
export function timingContext(target: HTMLElement) {
  let opened = $state(false);
  const menu: TimingMenu = {
    open() { opened = true; },
    register(panel) {
      $effect(() => {
        const lyrics = panel.adjustment;
        if (!opened || !lyrics) return;
        const sheet = mount(NpTimingMenu, { target, props: { lyrics, onClose() {} } });
        return () => { void unmount(sheet); };
      });
      return () => {};
    },
  };
  return new Map([[TIMING_MENU, menu]]);
}
