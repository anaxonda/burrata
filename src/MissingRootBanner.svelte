<script lang="ts">
  let {
    root,
    busy = false,
    onLocate,
    onShowMissing,
    onDismiss,
  }: {
    root: string;
    busy?: boolean;
    onLocate: () => void | Promise<void>;
    onShowMissing: () => void;
    onDismiss: () => void;
  } = $props();
</script>

<div class="banner notice missing-root-banner" role="status">
  <span>Many downloaded files are missing from {root}.</span>
  <div class="missing-root-actions">
    <button type="button" disabled={busy} onclick={() => void onLocate()}>Locate moved folder…</button>
    <button type="button" disabled={busy} onclick={onShowMissing}>Show missing</button>
    <button
      type="button"
      aria-label="Dismiss missing files banner"
      onclick={onDismiss}
    >Dismiss</button>
  </div>
</div>

<style>
  .missing-root-banner {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 0.5rem;
  }
  .missing-root-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4rem;
  }
</style>
