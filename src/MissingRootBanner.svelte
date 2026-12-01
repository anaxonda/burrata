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
      class="notification-close"
      aria-label="Dismiss missing files banner"
      onclick={onDismiss}
    >Dismiss</button>
  </div>
</div>

<style>
  .missing-root-banner {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem 0.75rem;
  }
  .missing-root-actions {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.4rem;
    margin-left: auto;
  }
</style>
