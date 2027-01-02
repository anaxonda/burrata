<script lang="ts">
  import { webDevice } from "./lib/web-device.svelte";

  let { phone = false }: { phone?: boolean } = $props();
  const other = $derived(webDevice.other);
  const track = $derived(other ? other.session.queue[other.session.index] : null);
</script>

{#if phone && other && track}
  <div class="continue-chip">
    <button title={track.title + " · " + other.deviceName} onclick={() => void webDevice.continueHere()}>Continue here</button>
    <button aria-label="Dismiss Continue here" onclick={() => webDevice.dismiss()}>×</button>
  </div>
{:else if other && track}
  <div class="web-offer-banner" role="region" aria-label="Continue on this device">
    <button type="button" class="continue-here" onclick={() => void webDevice.continueHere()}>
      Continue here: {track.title} (from {other.deviceName})
    </button>
    <button type="button" class="dismiss" aria-label="Dismiss Continue here" onclick={() => webDevice.dismiss()}>×</button>
  </div>
{/if}

<style>
  .continue-chip { display:flex; align-items:center; background:var(--raised); border-radius:var(--preset-corner, 24px); }
  .continue-chip button { min-height:40px; padding:0 12px; background:transparent; border:0; box-shadow:none; color:var(--accent); font-size:14px; }
  .web-offer-banner { position: absolute; z-index: 1; top: 0; left: 0; right: 0; height: var(--offer-h, 34px); display: flex; align-items: center; justify-content: center; box-sizing: border-box; padding: 0 12px; background: color-mix(in srgb, var(--accent) 14%, var(--surface)); border-bottom: 1px solid var(--line); }
  .dismiss { border: 0; background: transparent; color: var(--accent); cursor: pointer; padding: 0 10px; min-height: 30px; }
  .continue-here { max-width: 100%; min-height: 0; padding: 0 6px; border: 0; background: transparent; color: var(--accent); font-size: 13px; font-weight: 600; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
