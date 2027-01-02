<script lang="ts">
  /** The Undo notice for lib/undo-removal. A dialog places its own (`local`), because the page's is behind it. */
  import { onMount } from "svelte";
  import { holdRemoval, undoRemoval, commitRemoval, undoState } from "./lib/undo-removal.svelte";
  let { local = false }: { local?: boolean } = $props();
  onMount(() => {
    if (!local) return;
    undoState.hosts++;
    return () => { undoState.hosts--; };
  });
</script>

{#if undoState.current && (local || !undoState.hosts)}
  <div class="banner notice undo-removal" role="status" onmouseenter={() => holdRemoval(true)} onmouseleave={() => holdRemoval(false)} onfocusin={() => holdRemoval(true)} onfocusout={() => holdRemoval(false)}>
    <span title={undoState.current.message}>{undoState.current.message}</span>
    <button type="button" onclick={undoRemoval}>Undo</button>
    <button type="button" class="notification-close" aria-label="Dismiss notice" onclick={() => void commitRemoval()}>×</button>
  </div>
{:else if undoState.failure && (local || !undoState.hosts)}
  <div class="banner notice undo-removal" role="alert">
    <span title={undoState.failure}>{undoState.failure}</span>
    <button type="button" class="notification-close" aria-label="Dismiss notice" onclick={() => undoState.failure = ""}>×</button>
  </div>
{/if}

<style>
  /* One row: the text gives way (ellipsis), Undo and close stay beside it. */
  .undo-removal { display: flex; flex-wrap: nowrap; align-items: center; gap: 8px; box-sizing: border-box; min-width: 0; max-width: 100%; }
  .undo-removal > span { flex: 1; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  /* A failure has no buttons to make room for, and its last words must be read. */
  .undo-removal[role="alert"] > span { white-space: normal; }
  .undo-removal > button { flex: none; margin: 0; }
  :global(.app-shell.phone .notification-stack) .banner.undo-removal.undo-removal, :global(.app-shell.phone) .banner.undo-removal { padding-block: 0; }
</style>
