<script lang="ts">
  import { onMount } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";

  let { title, hint, count = 0, wanted = 12, waiting = false, error = "", onTap, onCancel }: {
    title: string; hint: string; count?: number; wanted?: number;
    /** Before the first click: tapping does not count yet. */
    waiting?: boolean; error?: string; onTap: () => void; onCancel: () => void;
  } = $props();

  onMount(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); onCancel(); return; }
      if ((event.code === "Space" || event.code === "KeyT") && !event.repeat) { event.preventDefault(); onTap(); }
    };
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  });
</script>

<!-- A modal dialog, so it sits above the sheet it was opened from; its presses must not count as "outside" that sheet. -->
<dialog class="tap-overlay" aria-label={title} data-tap-delay use:modalDialog={{ onCancel, noAutofocus: true }} onpointerdown={(event) => event.stopPropagation()} onclick={(event) => event.stopPropagation()}>
  <div class="tap-card">
    <h2>{title}</h2>
    <p>{hint}</p>
    <button type="button" class="tap-pad" aria-label="Tap" onpointerdown={(event) => { event.preventDefault(); onTap(); }}>{waiting ? "Get ready…" : "Tap"}</button>
    <p class="tap-count" role="status">{count} / {wanted}</p>
    {#if error}<p class="tap-error" role="alert">{error}</p>{/if}
    <button type="button" onclick={() => onCancel()}>Cancel</button>
  </div>
</dialog>

<style>
  .tap-overlay{position:fixed;inset:0;z-index:4000;display:grid;place-items:center;background:#000c;padding:16px;margin:0;border:0;width:100%;height:100%;max-width:100%;max-height:100%;box-sizing:border-box;color:inherit;outline:none}.tap-overlay::backdrop{background:transparent}
  .tap-card{display:grid;gap:.7rem;justify-items:center;text-align:center;max-width:420px;width:100%;padding:1.2rem;border-radius:16px;background:var(--surface,#18221d);color:var(--text,#e5ebe7)}
  .tap-card h2,.tap-card p{margin:0}.tap-pad{width:min(70vw,260px);height:min(70vw,260px);border-radius:50%;font-size:1.6rem;font-weight:700;touch-action:manipulation;border:3px solid var(--accent,#b7e88b);background:#ffffff10;color:inherit;cursor:pointer}
  .tap-pad:active{background:#ffffff30}.tap-error{color:#ffb4a8}.tap-count{font-variant-numeric:tabular-nums;color:var(--muted,#b5beb8)}
</style>
