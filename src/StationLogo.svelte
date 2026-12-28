<script lang="ts">
  import { directStationLogo, resolveStationLogo } from "./lib/radio-station-art";

  let { stationId, favicon = "", name = "", recover = true }: { stationId: string; favicon?: string | null; name?: string; /** Ask the host for a logo this page cannot load itself. */ recover?: boolean } = $props();
  /** Two letters and a colour from the station name, so a logo-less station is still told apart. */
  const initials = $derived(name.split(/[^\p{L}\p{N}]+/u).filter(Boolean).slice(0, 2).map(word => Array.from(word)[0]!.toUpperCase()).join(""));
  const hue = $derived(Array.from(name || stationId).reduce((sum, char) => (sum * 31 + char.codePointAt(0)!) % 360, 7));
  let resolvedSrc = $state("");
  let failed = $state(false);
  const direct = $derived(failed ? "" : directStationLogo(favicon));
  const src = $derived(direct || resolvedSrc);
  $effect(() => {
    const id = stationId;
    if (direct || !recover) return;
    let live = true;
    void resolveStationLogo(id).then(image => { if (live && image) resolvedSrc = image; });
    return () => { live = false; };
  });
</script>

{#if src}<img {src} alt="" loading="lazy" onerror={() => { failed = true; }} />{:else if initials}<span class="station-initials" style:background={`hsl(${hue} 38% 30%)`} style:color={`hsl(${hue} 70% 88%)`} aria-hidden="true">{initials}</span>{:else}♫{/if}

<style>
  .station-initials { display: grid; place-items: center; width: 100%; height: 100%; font-weight: 700; font-size: 1em; letter-spacing: .02em; }
</style>
