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
    <span>{undoState.current.message}</span>
    <button type="button" onclick={undoRemoval}>Undo</button>
    <button type="button" class="notification-close" aria-label="Dismiss notice" onclick={() => void commitRemoval()}>×</button>
  </div>
{:else if undoState.failure && (local || !undoState.hosts)}
  <div class="banner notice undo-removal" role="alert">
    <span>{undoState.failure}</span>
    <button type="button" class="notification-close" aria-label="Dismiss notice" onclick={() => undoState.failure = ""}>×</button>
  </div>
{/if}
