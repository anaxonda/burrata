<script lang="ts">
  let { svg, compact = false, expired = false, browserPending = false }: {
    svg?: string | null; compact?: boolean; expired?: boolean; browserPending?: boolean;
  } = $props();
</script>

<div class="share-qr-code" class:guest-qr={compact} class:expired>
  {#if svg}{@html svg}{:else if browserPending}<p>Preparing the browser certificate. The code below works for the Burrata app now.</p>{:else}<p>No network address was found for this device. Connect to a network and try again.</p>{/if}
  {#if expired}<div class="share-qr-expired">Expired</div>{/if}
</div>

<style>
  .share-qr-code { position: relative; flex: none; width: min(58vmin, 420px); aspect-ratio: 1; background: #fff; border-radius: var(--preset-corner, 12px); overflow: hidden; }
  .share-qr-code p { color: #222; padding: 1rem; }
  .share-qr-code :global(svg) { width: 100%; height: 100%; display: block; }
  .share-qr-code.expired :global(svg) { opacity: 0.08; }
  .share-qr-expired { position: absolute; inset: 0; display: grid; place-items: center; color: #222; font-size: 2rem; font-weight: 700; }
  .guest-qr { width: min(56vmin, 300px, 100%); }
</style>
