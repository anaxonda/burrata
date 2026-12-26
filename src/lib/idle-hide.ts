/** Auto-hide of playback controls in the artwork view: hide after `delayMs` without activity, reveal on any activity.
 *  Never hides while `blocked()` (menu/sheet open, drag, seek, text input, paused, setting off). Pure timers: testable with fake timers. */
export interface IdleHide { poke(): void; /** Hide at once, on request; the next activity reveals as usual. */ hide(): void; stop(): void }
export function createIdleHide(options: { delayMs?: number; blocked: () => boolean; onChange: (hidden: boolean) => void }): IdleHide {
  const delay = options.delayMs ?? 3000;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let hidden = false;
  const set = (value: boolean) => { if (hidden !== value) { hidden = value; options.onChange(value); } };
  const arm = () => {
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => { timer = null; if (options.blocked()) arm(); else set(true); }, delay);
  };
  arm();
  return {
    poke() { set(false); arm(); },
    hide() { if (timer) clearTimeout(timer); timer = null; set(true); },
    stop() { if (timer) clearTimeout(timer); timer = null; set(false); },
  };
}
export const hideControlsKey = "burrata.np-hide-controls.v1";
export const parseHideControls = (value: string | null | undefined): boolean => value !== "0";
