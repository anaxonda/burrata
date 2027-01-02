<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import { observeArtwork, type ArtworkLookup } from "./lib/visible-artwork";
  import type { ArtworkUpgradeCandidate } from "./lib/fullscreen-artwork";
  import { generatedCover, type GeneratedCoverInput } from "./lib/generated-cover";
  import { analyzeLogoImage, type LogoDisplay } from "./lib/logo-display";
  let { placeholderText = "", onArtworkError, urls = [], upgradeCandidates = [], ambient = false, fit = "cover", rejectPlaceholder = false, fillFrame = false, generated = null, generatedText = true, logo = false, label = false, artworkLookup }: { /** Track identity for the generated cover drawn when there is no artwork (instead of the note glyph). */ generated?: GeneratedCoverInput | null; /** Print title and artist on the generated cover (false where the surrounding view already shows them). */ generatedText?: boolean; /** Shown instead of the note glyph while there is no picture, e.g. an initial. */ placeholderText?: string; /** The image is a radio station logo: shown on a backdrop, sized by its shape. */ logo?: boolean; /** The frame is a circular record label: centre generated text, keep logos inside the circle. */ label?: boolean; onArtworkError?: (url: string) => void; artworkLookup?: ArtworkLookup; urls?: (string | null | undefined)[]; upgradeCandidates?: ArtworkUpgradeCandidate[]; ambient?: boolean; fit?: "cover" | "contain"; rejectPlaceholder?: boolean; fillFrame?: boolean } = $props();
  let loadedArtwork = $state<{ key: string; url: string } | null>(null);
  const sources = $derived([...new Set([...urls, loadedArtwork?.key === artworkLookup?.key ? loadedArtwork?.url : null].filter((url): url is string => Boolean(url)))]);
  const signature = $derived(`${artworkLookup?.key ?? ""}\n${urls.filter(Boolean).join("\n")}\n--upgrade--\n${upgradeCandidates.map(candidate => candidate.url).join("\n")}`);
  let index = $state(0);
  let upgradedSource = $state<string | null>(null);
  let upgradeAttempted = false;
  let upgradeGeneration = 0;
  $effect(() => { signature; index = 0; upgradedSource = null; upgradeAttempted = false; upgradeGeneration++; });
  const source = $derived(upgradedSource ?? sources[index]);
  let frameEl = $state<HTMLElement | null>(null);
  let lightTheme = $state(false);
  // The app marks light themes with a `.light` ancestor; read it when the frame mounts or the identity changes.
  $effect(() => { generated; logo; lightTheme = Boolean(frameEl?.closest(".light")); });
  const generatedUrl = $derived(generated ? generatedCover(generated, { light: lightTheme, label, text: generatedText }).dataUrl : null);
  let logoLayout = $state<LogoDisplay | null>(null);
  $effect(() => { source; logoLayout = null; });

  function targetPixelWidth(node: HTMLImageElement) {
    const cssWidth = node.parentElement?.clientWidth || 600;
    const density = typeof devicePixelRatio === "number" ? Math.max(1, Math.min(devicePixelRatio, 2)) : 1;
    return Math.min(1200, Math.max(600, Math.ceil(cssWidth * density)));
  }

  const shortSide = (width: number, height: number) => Math.min(width, height);

  function tryUpgrade(node: HTMLImageElement, originalSize: number) {
    if (upgradeAttempted || !upgradeCandidates.length) return;
    const target = targetPixelWidth(node);
    if (originalSize >= target) return;
    upgradeAttempted = true;
    const token = upgradeGeneration;
    const improvements = [...new Map(upgradeCandidates
      .filter(candidate => shortSide(candidate.width, candidate.height) > originalSize
        && candidate.url !== node.currentSrc && candidate.url !== node.src)
      .map(candidate => [candidate.url, candidate])).values()];
    const sizeOf = (candidate: ArtworkUpgradeCandidate) => shortSide(candidate.width, candidate.height);
    // Preserve the provider's image preference for candidates that can fill the
    // view. If those fail, seek the largest improvement over the current image.
    const candidates = [
      ...improvements.filter(candidate => sizeOf(candidate) >= target),
      ...improvements.filter(candidate => sizeOf(candidate) < target)
        .sort((left, right) => sizeOf(right) - sizeOf(left)),
    ];
    let best: { url: string; size: number } | null = null;
    const loadNext = (candidateIndex: number) => {
      if (token !== upgradeGeneration) return;
      if (candidateIndex >= candidates.length) {
        if (best) upgradedSource = best.url;
        return;
      }
      const probe = new Image();
      const candidate = candidates[candidateIndex]!;
      probe.onload = () => {
        if (token !== upgradeGeneration) return;
        const size = shortSide(probe.naturalWidth, probe.naturalHeight);
        if (size >= target) {
          upgradedSource = candidate.url;
          return;
        }
        if (size > (best?.size ?? originalSize)) best = { url: candidate.url, size };
        loadNext(candidateIndex + 1);
      };
      probe.onerror = () => loadNext(candidateIndex + 1);
      probe.src = candidate.url;
    };
    loadNext(0);
  }

  // A source much smaller than its frame (a station favicon, a tiny thumbnail)
  // is shown at up to twice its natural size, centred, instead of stretched.
  let smallSourceSize = $state<number | null>(null);
  $effect(() => { source; smallSourceSize = null; });
  function onImageLoad(event: Event) {
    const node = event.currentTarget as HTMLImageElement;
    // YouTube serves a 120x90 placeholder (HTTP 200) when maxresdefault is missing.
    if (rejectPlaceholder && !upgradedSource && node.naturalWidth > 0 && node.naturalWidth <= 120 && index < sources.length - 1) {
      index += 1;
      return;
    }
    const natural = shortSide(node.naturalWidth, node.naturalHeight);
    const frame = node.parentElement?.clientWidth ?? 0;
    if (logo) { logoLayout = analyzeLogoImage(node, lightTheme); smallSourceSize = null; return; }
    smallSourceSize = !fillFrame && natural > 0 && frame > natural * 2.5 ? Math.round(Math.min(natural * 2, frame * 0.45)) : null;
    tryUpgrade(node, natural);
  }

  function onImageError(event: Event) {
    const node = event.currentTarget as HTMLImageElement;
    if (node.getAttribute("src") !== source) return;
    if (upgradedSource) {
      upgradedSource = null;
      return;
    }
    onArtworkError?.(source);
    index += 1;
    if (index >= sources.length) tryUpgrade(node, 0);
  }
</script>

<span class="image-frame" class:contain-frame={fit === "contain"} class:logo-frame={logo && logoLayout !== null} class:label-frame={label} bind:this={frameEl} style:background={logo && logoLayout ? logoLayout.backdrop : undefined} aria-hidden="true">
  {#if artworkLookup && !source && loadedArtwork?.key !== artworkLookup.key}
    {@const lookup = artworkLookup}
    {#key lookup.key}<span class="artwork-sentinel" use:observeArtwork={{ ...lookup, apply: url => loadedArtwork = { key: lookup.key, url } }}></span>{/key}
  {/if}
  {#if source}<img src={source} alt="" loading="lazy" class:small-source={smallSourceSize !== null} class:contain-image={fit === "contain" || logo} class:fill-frame={fillFrame} class:logo-image={logo && logoLayout !== null} class:logo-tile={logoLayout?.tile} style={logo && logoLayout ? `width:${Math.round(logoLayout.scale * (label ? 78 : 100))}%;height:${Math.round(logoLayout.scale * (label ? 78 : 100))}%` : smallSourceSize ? `width:${smallSourceSize}px;height:${smallSourceSize}px` : undefined} onload={onImageLoad} onerror={onImageError} />
    {#if ambient}<img class="artwork-ambient" src={source} alt="" loading="lazy" decoding="async" />{/if}
  {:else if generatedUrl}<img class="generated-cover" src={generatedUrl} alt="" decoding="async" />{#if ambient}<img class="artwork-ambient" src={generatedUrl} alt="" decoding="async" />{/if}
  {:else}<span class="placeholder" data-icon={placeholderText ? undefined : "music"}>{#if placeholderText}{placeholderText}{:else}<MenuIcon name="music" size="1em" />{/if}</span>{/if}
</span>

<style>
  .artwork-sentinel{position:absolute;inset:0;pointer-events:none}
  .image-frame{position:relative;display:grid;place-items:center;width:100%;height:100%;overflow:hidden;border-radius:inherit;background:var(--raised)}
  .contain-frame{grid-template:minmax(0,1fr)/minmax(0,1fr);min-width:0;min-height:0}
  img:not(.artwork-ambient){width:100%;height:100%;object-fit:cover}
  img.contain-image:not(.artwork-ambient){object-fit:contain}
  img.fill-frame:not(.artwork-ambient){width:100%;height:100%}
  img.logo-image:not(.artwork-ambient){object-fit:contain}
  img.logo-tile:not(.artwork-ambient){background:#fff;border-radius:var(--preset-corner, 6%);padding:4%;box-sizing:border-box}
  .label-frame img.logo-tile:not(.artwork-ambient){border-radius:50%;padding:9%}
  img.generated-cover:not(.artwork-ambient){object-fit:cover}
  img.small-source{object-fit:contain;border-radius:var(--preset-corner, 12%)}.placeholder{color:color-mix(in srgb,var(--accent) 55%,var(--text));font-size:clamp(14px,34cqw,64px);line-height:1}
  /* An empty cover reads as a tile with a note icon in both themes, not as a hole (the raised fill alone is nearly the page colour in light). */
  .image-frame:has(.placeholder){container-type:inline-size;background:color-mix(in srgb,var(--accent) 16%,var(--raised));box-shadow:inset 0 0 0 1px color-mix(in srgb,var(--text) 10%,transparent)}
</style>
