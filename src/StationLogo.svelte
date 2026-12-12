<script lang="ts">
  import { directStationLogo, resolveStationLogo } from "./lib/radio-station-art";

  let { stationId, favicon = "" }: { stationId: string; favicon?: string | null } = $props();
  let resolvedSrc = $state("");
  let failed = $state(false);
  const direct = $derived(failed ? "" : directStationLogo(favicon));
  const src = $derived(direct || resolvedSrc);
  $effect(() => {
    const id = stationId;
    if (direct) return;
    let live = true;
    void resolveStationLogo(id).then(image => { if (live && image) resolvedSrc = image; });
    return () => { live = false; };
  });
</script>

{#if src}<img {src} alt="" loading="lazy" onerror={() => { failed = true; }} />{:else}♫{/if}
