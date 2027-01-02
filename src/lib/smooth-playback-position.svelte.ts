import { pageVisibility } from "./page-visibility.svelte";
import { windowIdle } from "./window-idle.svelte";

/** Animate only the seek control, keeping backend updates and app state unchanged. */
export function smoothPlaybackPosition(read: () => { position: number; duration: number; playing: boolean; identity: unknown }) {
  let value = $state(0);
  $effect(() => {
    const { position, duration, playing, identity } = read();
    void identity;
    const anchor = Number.isFinite(position) ? Math.max(0, Math.min(duration || 0, position)) : 0;
    // A window nobody uses shows whole seconds.
    if (windowIdle.idle) { value = Math.floor(anchor); return; }
    value = anchor;
    if (!playing || duration <= 0 || pageVisibility.hidden) return;
    const started = performance.now();
    // A song's seek bar moves a few pixels a second, and each change redraws the window. Reports arrive 4 times a
    // second, so from a minute up this only fills in when they are late; a short recording gets more updates, so the
    // marker never jumps over many pixels.
    const interval = duration >= 60 ? 300 : Math.max(16, Math.min(100, duration / 2));
    let timer: ReturnType<typeof setTimeout> | undefined;
    const advance = () => {
      const elapsed = performance.now() - started;
      // Stop extrapolating when reports stop arriving; never run into the next song.
      value = Math.min(duration, anchor + Math.min(1, Math.max(0, elapsed) / 1000));
      if (elapsed < 1000) timer = setTimeout(advance, interval);
    };
    timer = setTimeout(advance, interval);
    return () => clearTimeout(timer);
  });
  return { get value() { return value; } };
}
