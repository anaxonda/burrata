import { pageVisibility } from "./page-visibility.svelte";

/** Animate only the seek control, keeping backend updates and app state unchanged. */
export function smoothPlaybackPosition(read: () => { position: number; duration: number; playing: boolean; identity: unknown }) {
  let value = $state(0);
  $effect(() => {
    const { position, duration, playing, identity } = read();
    void identity;
    const anchor = Number.isFinite(position) ? Math.max(0, Math.min(duration || 0, position)) : 0;
    value = anchor;
    if (!playing || duration <= 0 || pageVisibility.hidden) return;
    const started = performance.now();
    // A seek bar moves a few pixels a second: redrawing it every frame only costs CPU. Ten updates a second is the
    // range input's own 0.1 s step; a short recording gets more, so the marker never jumps over a pixel.
    const interval = Math.max(16, Math.min(100, duration / 2));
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
