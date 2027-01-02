<script lang="ts">
  import { onMount } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";

  let { title, hint, count = 0, wanted = 12, waiting = false, error = "", onTap, onCancel }: {
    title: string; hint: string; count?: number; wanted?: number;
    /** Before the first click, or while the song is not sounding: tapping does not count yet. */
    waiting?: boolean; error?: string;
    /** `at`: when the finger or key went down (the clock of performance.now). */
    onTap: (at: number) => void; onCancel: () => void;
  } = $props();

  /** A press whose click has not come yet. */
  let pressed = false;
  const isCancel = (target: EventTarget | null) => target instanceof Element && Boolean(target.closest("[data-tap-cancel]"));
  function press(event: PointerEvent) {
    event.stopPropagation();
    if (isCancel(event.target) || event.isPrimary === false || event.button > 0) return;
    event.preventDefault();
    pressed = true;
    onTap(event.timeStamp);
  }
  /** The last tap closes this view while the finger is still down: its click must not reach a button underneath. */
  function swallowClick() {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const done = () => {
      clearTimeout(timer);
      window.removeEventListener("click", stop, true); window.removeEventListener("pointerdown", done, true);
      window.removeEventListener("pointerup", released, true); window.removeEventListener("pointercancel", released, true);
    };
    const stop = (event: Event) => { event.preventDefault(); event.stopImmediatePropagation(); done(); };
    const released = () => { clearTimeout(timer); timer = setTimeout(done, 400); };
    window.addEventListener("click", stop, true); window.addEventListener("pointerdown", done, true);
    window.addEventListener("pointerup", released, true); window.addEventListener("pointercancel", released, true);
  }

  onMount(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); onCancel(); return; }
      if (event.code !== "Space" && event.code !== "KeyT" || event.code === "Space" && isCancel(event.target)) return;
      event.preventDefault();
      if (!event.repeat) onTap(event.timeStamp);
    };
    window.addEventListener("keydown", key, true);
    return () => { window.removeEventListener("keydown", key, true); if (pressed) swallowClick(); };
  });
</script>

<!-- A modal dialog, so it sits above the sheet it was opened from; its presses must not count as "outside" that sheet. -->
<dialog class="tap-overlay" aria-label={title} data-tap-delay use:modalDialog={{ onCancel, noAutofocus: true }} onpointerdown={press} onpointercancel={() => { pressed = false; }} onclick={(event) => { event.stopPropagation(); pressed = false; }}>
  <div class="tap-card">
    <h2>{title}</h2>
    <p>{hint}</p>
    <button type="button" class="tap-pad" aria-label="Tap">{waiting ? "Get ready…" : "Tap"}</button>
    <p class="tap-count" role="status">{count} of {wanted}</p>
    {#if error}<p class="tap-error" role="alert">{error}</p>{/if}
    <button type="button" data-tap-cancel onclick={() => onCancel()}>Cancel</button>
  </div>
</dialog>

<style>
  .tap-overlay{position:fixed;inset:0;z-index:4000;display:grid;place-items:center;background:#000c;padding:16px;margin:0;border:0;width:100%;height:100%;max-width:100%;max-height:100%;box-sizing:border-box;color:inherit;outline:none;cursor:pointer}.tap-overlay::backdrop{background:transparent}
  /* Quick taps anywhere are taps: no zoom, scrolling, selection or callout. */
  .tap-overlay,.tap-overlay *{touch-action:none;user-select:none;-webkit-user-select:none;-webkit-touch-callout:none;-webkit-tap-highlight-color:transparent}
  .tap-card{display:grid;gap:.7rem;justify-items:center;text-align:center;max-width:420px;width:100%;box-sizing:border-box;padding:1.2rem;border-radius:var(--preset-corner, 16px);background:var(--surface,#18221d);color:var(--text,#e5ebe7)}
  .tap-card h2,.tap-card p{margin:0}.tap-pad{width:min(70vw,38vh,260px);height:min(70vw,38vh,260px);border-radius:50%;font-size:1.6rem;font-weight:700;border:3px solid var(--accent,#b7e88b);background:#ffffff10;color:inherit;cursor:pointer}
  .tap-overlay:active .tap-pad{background:#ffffff30}.tap-error{color:var(--danger)}.tap-count{font-variant-numeric:tabular-nums;color:var(--muted,#b5beb8)}
</style>
