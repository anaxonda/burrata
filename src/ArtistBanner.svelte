<script lang="ts">
  import type { Snippet } from "svelte";
  import { safeArtworkUrls } from "./lib/artwork-url";
  import { observeArtwork, type ArtworkLookup } from "./lib/visible-artwork";

  let {
    name, nameContent, originalName, label, artworkUrl, artworkFallback, artworkLookup, heading = "h2", class: className = "", details, actions, back, portraitTools, onArtworkError, ariaLabel, oncontextmenu,
  }: {
    name: string;
    nameContent?: Snippet;
    originalName?: string;
    label?: string;
    artworkUrl?: string | null;
    artworkFallback?: string | null;
    artworkLookup?: ArtworkLookup;
    ariaLabel?: string;
    oncontextmenu?: (event: MouseEvent) => void;
    heading?: "h1" | "h2";
    class?: string;
    details?: Snippet;
    actions?: Snippet;
    /** Phone: the page's Back control, drawn over the hero's top-left corner. */
    back?: Snippet;
    /** Quiet controls over the portrait's corner (shown on hover, focus or touch). */
    portraitTools?: Snippet;
    onArtworkError?: (url: string) => void;
  } = $props();
  let failedArtwork = $state<string[]>([]);
  let loadedArtwork = $state<{ key: string; url: string } | null>(null);
  const remoteSource = $derived(safeArtworkUrls([artworkUrl, artworkFallback]).find(url => !failedArtwork.includes(url)));
  const source = $derived(remoteSource ?? (loadedArtwork && loadedArtwork.key === artworkLookup?.key
    && !failedArtwork.includes(loadedArtwork.url) ? loadedArtwork.url : undefined));

  function rejectArtwork(event: Event) {
    const url = (event.currentTarget as HTMLImageElement).getAttribute("src");
    if (!url) return;
    failedArtwork = [...failedArtwork, url];
    onArtworkError?.(url);
  }
</script>

<header class={`artist-banner ${className}`} style:--artist-artwork={source ? `url(${JSON.stringify(source)})` : undefined} role={ariaLabel ? "group" : undefined} aria-label={ariaLabel} {oncontextmenu}>
  {#if back}<div class="hero-back">{@render back()}</div>{/if}
  <div class="portrait" aria-hidden="true">
    {#if artworkLookup && !remoteSource}
      {@const lookup = artworkLookup}
      {#key lookup.key}<span class="artwork-sentinel" use:observeArtwork={{ ...lookup, apply: url => loadedArtwork = { key: lookup.key, url } }}></span>{/key}
    {/if}
    {#if source}<img src={source} alt="" onerror={rejectArtwork} />{:else}<span class="placeholder">♫</span>{/if}
  </div>
  {#if portraitTools}<div class="portrait-tools">{@render portraitTools()}</div>{/if}
  <div class="identity">
    {#if label}<p class="eyebrow">{label}</p>{/if}
    <svelte:element this={heading} class="artist-name">{#if nameContent}{@render nameContent()}{:else}{name}{/if}</svelte:element>
    {#if originalName}<small class="original-name">{originalName}</small>{/if}
    {@render details?.()}
    {#if actions}<div class="artist-actions">{@render actions()}</div>{/if}
  </div>
</header>

<style>
  .portrait-tools { position:absolute; inset-inline-start:clamp(12px,2vw,20px); bottom:clamp(12px,2vw,20px); z-index:2; opacity:0; transition:opacity .15s; }
  .artist-banner:hover .portrait-tools, .artist-banner:focus-within .portrait-tools { opacity:1; }
  @media (hover:none) { .portrait-tools { opacity:.85; } }
  .original-name { color: var(--muted); }
  /* A very narrow or very short phone: the round Back button gets its own column instead of lying on the portrait. */
  @media (max-width: 340px), (max-height: 200px) {
    :global(.app-shell.phone) .artist-banner:not(.one-row):has(> .hero-back) { padding-left: 50px; }
  }
  .artist-banner {
    position:relative; isolation:isolate; display:flex; align-items:flex-end;
    gap:clamp(12px,2vw,20px); flex:none; min-width:0; min-height:clamp(132px,16vw,198px);
    box-sizing:border-box; padding:clamp(12px,2vw,20px); border-radius:var(--preset-corner, 9px);
    background:linear-gradient(145deg,color-mix(in srgb,var(--accent) calc(13% * var(--wash, 1)),var(--surface)),var(--base));
  }
  .artist-banner::before {
    content:""; position:absolute; inset:0; z-index:-1; border-radius:inherit;
    background:linear-gradient(90deg,var(--base),transparent),var(--artist-artwork) center / cover no-repeat;
    filter:blur(24px) saturate(var(--ambient-saturation,1)); clip-path:inset(0 round 9px); opacity:calc(.35 * var(--wash, 1)); pointer-events:none;
  }
  .portrait {
    position:relative; display:grid; place-items:center; flex:none; width:clamp(72px,14vw,148px);
    aspect-ratio:1; overflow:hidden; border-radius:var(--preset-corner, 8px); background:var(--surface); box-shadow:0 8px 24px #0004;
  }
  .artwork-sentinel { position:absolute; inset:0; pointer-events:none; }
  .portrait img { width:100%; height:100%; object-fit:cover; }
  .placeholder { color:var(--muted); font-size:clamp(24px,5vw,46px); }
  .identity { flex:1; min-width:0; overflow-wrap:anywhere; }
  .identity > p { margin:0; color:var(--muted); font-size:.76rem; }
  .artist-name { margin:.2rem 0 .35rem; font-size:clamp(22px,3vw,42px); line-height:1.08; }
  .artist-actions { display:flex; flex-wrap:wrap; align-items:center; gap:.35rem; margin-top:.4rem; }
  .artist-actions :global(.source-actions-trigger) { margin-inline-start:auto; }
  @media(max-width:620px) { .artist-banner { align-items:center; } }
</style>
