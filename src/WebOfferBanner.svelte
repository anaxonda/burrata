<script lang="ts">
  import { webDevice } from "./lib/web-device.svelte";

  const other = $derived(webDevice.other);
  const track = $derived(other ? other.session.queue[other.session.index] : null);
</script>

{#if other && track}
  <div class="web-offer-banner" role="region" aria-label="Continue on this device">
    <button type="button" class="continue-here" onclick={() => void webDevice.continueHere()}>
      Continue here: {track.title} (from {other.deviceName})
    </button>
  </div>
{/if}

<style>
  .web-offer-banner { position: absolute; z-index: 1; top: 0; left: 0; right: 0; height: var(--offer-h, 36px); display: flex; align-items: center; justify-content: center; box-sizing: border-box; padding: 0 12px; background: color-mix(in srgb, var(--accent) 14%, var(--surface)); border-bottom: 1px solid var(--line); }
  .continue-here { max-width: 100%; min-height: 0; padding: 0 6px; border: 0; background: transparent; color: var(--accent); font-size: 13px; font-weight: 600; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
</style>
