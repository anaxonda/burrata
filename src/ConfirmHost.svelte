<script lang="ts">
  import Dialog from "./Dialog.svelte";
  import { answerConfirm, confirmState } from "./lib/confirm.svelte";
</script>

{#if confirmState.current}
  {@const request = confirmState.current}
  <Dialog title={request.title} size="sm" class="confirm-dialog" closeLabel={request.cancelLabel} onClose={() => answerConfirm(false)}>
    <p class="confirm-message">{request.message}</p>
    {#if request.check}{@const check = request.check}<label class="confirm-check"><input type="checkbox" checked={check.checked} onchange={event => check.set(event.currentTarget.checked)} /> {check.label}</label>{/if}
    {#snippet footer()}
      <button type="button" onclick={() => answerConfirm(false)}>{request.cancelLabel}</button>
      {#if request.extra}{@const extra = request.extra}<button type="button" onclick={() => { const run = extra.run; answerConfirm(false); run(); }}>{extra.label}</button>{/if}
      <button type="button" class:primary={!request.danger} class:danger={request.danger} onclick={() => answerConfirm(true)}>{request.confirmLabel}</button>
    {/snippet}
  </Dialog>
{/if}

<style>
  /* A phone's two answers sit side by side, clear of the lower edge. A third one keeps the stacked footer. */
  :global(.app-dialog.phone-dialog.confirm-dialog .app-dialog-footer:not(:has(button:nth-child(3)))) { grid-auto-flow: column; grid-auto-columns: minmax(0, 1fr); }
  :global(.app-dialog.phone-dialog.confirm-dialog) { padding-bottom: calc(16px + var(--sai-bottom, 0px)); }
  .confirm-check { display: flex; align-items: center; gap: 10px; min-height: 44px; color: var(--text); font-size: 13px; cursor: pointer; }
  .confirm-check input { flex: none; width: 18px; height: 18px; min-height: 0; margin: 0; padding: 0; }
</style>
