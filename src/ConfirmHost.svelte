<script lang="ts">
  import Dialog from "./Dialog.svelte";
  import { answerConfirm, confirmState } from "./lib/confirm.svelte";
</script>

{#if confirmState.current}
  {@const request = confirmState.current}
  <Dialog title={request.title} size="sm" class="confirm-dialog" closeLabel={request.cancelLabel} onClose={() => answerConfirm(false)}>
    <p class="confirm-message">{request.message}</p>
    {#snippet footer()}
      <button type="button" onclick={() => answerConfirm(false)}>{request.cancelLabel}</button>
      {#if request.extra}{@const extra = request.extra}<button type="button" onclick={() => { const run = extra.run; answerConfirm(false); run(); }}>{extra.label}</button>{/if}
      <button type="button" class:primary={!request.danger} class:danger={request.danger} onclick={() => answerConfirm(true)}>{request.confirmLabel}</button>
    {/snippet}
  </Dialog>
{/if}
