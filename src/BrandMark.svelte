<script lang="ts">
  import burrataLogo from "./assets/branding/burrata.png";

  let { presetsOnly = false }: { presetsOnly?: boolean } = $props();
</script>

<span class="brand-mark" class:presets-only={presetsOnly} aria-hidden="true">
  {#if !presetsOnly}<img src={burrataLogo} alt="" width="30" height="30" />{/if}
  <svg viewBox="0 0 32 32" width="30" height="30" focusable="false" aria-hidden="true">
    <path class="frame" d="M1 1h30v30H1z" />
    <path class="leaf" d="M17.8 7.8c1.7-3.3 4.2-4.5 7.6-3.9-1 3.4-4.4 5.2-7.6 3.9Z" />
    <path class="pouch" d="M12.9 9.9c-.2 2.4-3 2.9-4.8 5-2.8 3.2-2.6 7.7.3 10.7 3.5 3.5 10.8 3.5 14.8.2 3.1-2.6 3.6-7.3 1-10.7-1.7-2.2-5-2.8-5.2-5.2Z" />
    <path class="knot" d="m12.9 9.9-1.3-3.8 3.5 1.2 2.6-1.5 1.3 4.1Z" />
    <path class="note" d="M16.3 13.7c1.5 1.1 2.5 1.9 4.2 2v2.1c-1.1 0-2-.4-2.7-.9v5.4c0 1.6-1.5 2.7-3.3 2.7-1.5 0-2.5-.8-2.5-2s1.4-2.4 3.1-2.4l1.2.2Z" />
  </svg>
</span>

<style>
  .brand-mark { display: block; flex: none; width: var(--brand-mark-size, 30px); height: var(--brand-mark-size, 30px); }
  .presets-only, svg { display: none; }
  img, svg { width: 100%; height: 100%; }
  img { display: block; object-fit: contain; border-radius: 7px; }
  svg { fill: none; stroke-width: 1.55; stroke-linejoin: round; }
  .frame { fill: var(--mark-frame, var(--surface)); stroke: var(--mark-edge, var(--accent)); }
  .pouch, .knot { fill: var(--mark-pouch, var(--surface)); stroke: var(--mark-outline, var(--text)); }
  .leaf { fill: var(--mark-leaf, var(--surface)); stroke: var(--mark-leaf-edge, var(--accent)); }
  .note { fill: var(--mark-note, var(--accent)); }

  :global(.app-shell:is([data-print-palette], [data-theme])) .brand-mark { display: block; }
  :global(.app-shell:is([data-print-palette], [data-theme])) img { display: none; }
  :global(.app-shell:is([data-print-palette], [data-theme])) svg { display: block; }

  :global(.app-shell:is([data-theme="rave"], [data-theme="rave-dark"])) .brand-mark {
    --mark-frame: var(--accent);
    --mark-pouch: var(--accent-ink);
    --mark-outline: var(--accent-ink);
    --mark-leaf: var(--accent-ink);
    --mark-leaf-edge: var(--accent-ink);
  }
  :global(.app-shell[data-theme="okabe-ito"]) .brand-mark {
    --mark-edge: var(--line);
    --mark-pouch: var(--raised);
    --mark-leaf: var(--okabe-orange);
    --mark-leaf-edge: var(--okabe-black);
  }
</style>
