<script lang="ts">
  import { onMount } from "svelte";
  import { pushLayer } from "./lib/back-stack";
  import VideoDescriptionText from "./VideoDescriptionText.svelte";

  let { title, text, onClose }: { title: string; text: string; onClose: () => void } = $props();
  let panel: HTMLDivElement;
  const label = $derived(`Video description for ${title}`);

  onMount(() => {
    panel.focus({ preventScroll: true });
    function escape(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    }
    window.addEventListener("keydown", escape, true);
    const releaseBack = pushLayer(onClose);
    return () => { releaseBack(); window.removeEventListener("keydown", escape, true); };
  });
</script>

<div class="video-description-backdrop" role="presentation" onpointerdown={(event) => { if (event.target === event.currentTarget) onClose(); }}>
  <div bind:this={panel} class="video-description-dialog" role="dialog" aria-modal="true" aria-label={label} tabindex="-1">
    <header><strong>{title}</strong><button type="button" aria-label="Close video description" onclick={onClose}>×</button></header>
    <VideoDescriptionText {text} />
  </div>
</div>

<style>
  .video-description-backdrop { position: fixed; inset: 0; z-index: 120; display: grid; place-items: center; background: #0006; }
  .video-description-dialog {
    box-sizing: border-box; width: min(32rem, calc(100vw - 16px)); max-height: 70vh; overflow: auto;
    overscroll-behavior: contain; padding: 0.75rem; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px);
    background: var(--raised, #222); color: var(--text, #eee); box-shadow: 0 8px 24px #0006;
  }
  .video-description-dialog :global(.video-description-text) { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  .video-description-dialog :global(a) { color: var(--accent); text-decoration: underline; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 8px; }
  header button { border: 0; background: transparent; color: var(--muted); font-size: 20px; cursor: pointer; }
</style>
