<script lang="ts">
  import burrataLogo from "./assets/branding/burrata.png";

  let { presetsOnly = false }: { presetsOnly?: boolean } = $props();
</script>

<span class="brand-mark" class:presets-only={presetsOnly} aria-hidden="true">
  {#if !presetsOnly}<img src={burrataLogo} alt="" width="30" height="30" />{/if}
  <svg viewBox="0 0 32 32" width="30" height="30" focusable="false" aria-hidden="true">
    <path class="leaf" d="M17.5 8.9c1.2-4.8 4.6-6.9 9.5-6.5-1 4.6-4.5 7.7-9.5 6.5Z" />
    <path class="pouch" d="M12.5 9.3c-2.2-1.3-2.7-3.3-1.2-4.6 1.8-1.6 4.7-.1 6 4.4 6.2.7 10.9 4.7 11.3 10.2.5 6.3-4.5 10.9-11.8 11C8.7 30.4 3 26 3.3 19.8c.2-5 4.4-9.1 9.2-10.5Z" />
    <path class="sound-arc" d="M24.8 17.2c.9 3.7-.6 6.6-3.4 8.3" />
    <path class="sound-arc inner-arc" d="M22.5 19.4c.2 1.6-.6 3-1.9 4" />
    <path class="note" d="M16.4 12.4c1.7 1.1 3.1 1.8 4.3 3 1.1 1.1 1.5 2.3.8 2.9-.4.4-.8.2-1.1-.3-.6-1-1.5-1.7-2.5-2.1v6c0 2.1-1.8 3.6-4 3.6-1.9 0-3.3-1-3.3-2.5 0-1.9 1.8-3.3 4-3.3.7 0 1.3.1 1.8.3Z" />
  </svg>
</span>

<style>
  .brand-mark { display: block; flex: none; width: var(--brand-mark-size, 30px); height: var(--brand-mark-size, 30px); }
  .presets-only, svg { display: none; }
  img, svg { width: 100%; height: 100%; }
  img { display: block; object-fit: contain; border-radius: var(--preset-corner, 7px); }
  svg { fill: none; stroke-width: 1.55; stroke-linejoin: round; }
  .pouch { fill: var(--mark-pouch, var(--surface)); stroke: var(--mark-outline, var(--accent)); }
  .leaf { fill: var(--mark-leaf, var(--surface)); stroke: var(--mark-leaf-edge, var(--accent)); }
  .sound-arc { stroke: var(--mark-sound, var(--accent)); stroke-width: 1.7; stroke-linecap: round; }
  .inner-arc { display: none; stroke-width: 1.25; }
  .note { fill: var(--mark-note, var(--accent)); }

  :global(.app-shell:is([data-print-palette], [data-theme])) .brand-mark { display: block; }
  :global(.app-shell:is([data-print-palette], [data-theme])) img { display: none; }
  :global(.app-shell:is([data-print-palette], [data-theme])) svg { display: block; }

  :global(.app-shell:is([data-theme="rave"], [data-theme="rave-dark"], [data-theme="monochrome"], [data-theme="monochrome-dark"])) .brand-mark {
    --mark-pouch: var(--accent);
    --mark-outline: var(--accent);
    --mark-leaf: var(--accent);
    --mark-note: var(--accent-ink);
    --mark-sound: var(--accent-ink);
  }
  :global(.app-shell:is([data-theme="rave"], [data-theme="rave-dark"], [data-theme="okabe-ito"])) .inner-arc { display: inline; }
  :global(.app-shell[data-theme="okabe-ito"]) .brand-mark {
    --mark-outline: var(--text);
    --mark-sound: var(--text);
    --mark-leaf: var(--okabe-orange);
    --mark-leaf-edge: var(--okabe-black);
  }
</style>
