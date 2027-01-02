<script lang="ts">
  import TileIcon from "./TileIcon.svelte";
  let {
    src,
    fallbackSrc,
    alt,
    fallbackLabel,
    imageClass,
    placeholderClass,
    symbol = "♫",
    onImageError,
  }: {
    src?: string | null;
    fallbackSrc?: string | null;
    alt: string;
    fallbackLabel: string;
    imageClass: string;
    placeholderClass: string;
    symbol?: string;
    onImageError?: () => void;
  } = $props();

  function imageSource(value: string | null | undefined) {
    if (!value || !/^http:\/\//i.test(value)) return value;
    try {
      const url = new URL(value);
      if (url.username || url.password || url.port) return value;
      url.protocol = "https:";
      return url.href;
    } catch {
      return value;
    }
  }

  const primary = $derived(imageSource(src));
  const fallback = $derived(imageSource(fallbackSrc));
  let failed = $state<string | null>(null);
  let failedFallback = $state<string | null>(null);
  $effect(() => { primary; failed = null; });
  $effect(() => { fallback; failedFallback = null; });
  const imageUrl = $derived(primary && failed !== primary ? primary :
    fallback && fallback !== primary && failedFallback !== fallback ? fallback : null);
</script>

{#if imageUrl}
  {@const displayed = imageUrl}
  {@const isPrimary = displayed === primary}
  {#key displayed}<img class={imageClass} src={displayed} alt={isPrimary ? alt : ""} referrerpolicy="no-referrer" onerror={() => {
    if (isPrimary && displayed === primary) { failed = displayed; onImageError?.(); }
    else if (!isPrimary && displayed === fallback) failedFallback = displayed;
  }} />{/key}
{:else}
  <div class={placeholderClass} role="img" aria-label={fallbackLabel}><TileIcon glyph={symbol} size="1em" /></div>
{/if}
