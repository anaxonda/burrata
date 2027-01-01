<script lang="ts">
  import { directStationLogo, resolveStationLogo, type StationLogoLookup } from "./lib/radio-station-art";

  let { stationId, favicon = "", name = "", recover = true, lookup = resolveStationLogo }: { stationId: string; favicon?: string | null; name?: string; /** Ask the host for a logo this page cannot load itself. */ recover?: boolean; lookup?: StationLogoLookup } = $props();
  /** Two letters and a colour from the station name, so a logo-less station is still told apart. */
  const initials = $derived(name.split(/[^\p{L}\p{N}]+/u).filter(Boolean).slice(0, 2).map(word => Array.from(word)[0]!.toUpperCase()).join(""));
  const hue = $derived(Array.from(name || stationId).reduce((sum, char) => (sum * 31 + char.codePointAt(0)!) % 360, 7));
  type Source = { stationId: string; favicon: string; lookup: StationLogoLookup };
  type Image = Source & { url: string };
  const source = $derived({ stationId, favicon: directStationLogo(favicon), lookup });
  let resolved = $state.raw<Image | null>(null);
  let failedDirect = $state.raw<Image | null>(null);
  let failedRecovered = $state.raw<Image | null>(null);
  const matches = (image: Image | null) =>
    image?.stationId === source.stationId && image.favicon === source.favicon && image.lookup === source.lookup;
  const direct = $derived(matches(failedDirect) && failedDirect?.url === source.favicon ? "" : source.favicon);
  const recovered = $derived(matches(resolved) ? resolved?.url ?? "" : "");
  const src = $derived(direct || (matches(failedRecovered) && failedRecovered?.url === recovered ? "" : recovered));
  $effect(() => {
    const request = source;
    if (direct || !recover) return;
    let live = true;
    void request.lookup(request.stationId).then(url => { if (live && url) resolved = { ...request, url }; });
    return () => { live = false; };
  });
</script>

{#if src}{@const image = { ...source, url: src }}{#key image}<img {src} alt="" loading="lazy" referrerpolicy="no-referrer" onerror={() => { if (image.url === image.favicon) failedDirect = image; else failedRecovered = image; }} />{/key}{:else if initials}<span class="station-initials" style:background={`hsl(${hue} 38% 30%)`} style:color={`hsl(${hue} 70% 88%)`} aria-hidden="true">{initials}</span>{:else}♫{/if}

<style>
  .station-initials { display: grid; place-items: center; width: 100%; height: 100%; font-weight: 700; font-size: 1em; letter-spacing: .02em; }
</style>
