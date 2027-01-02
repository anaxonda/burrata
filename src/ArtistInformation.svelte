<script lang="ts">
  import "./information-section.css";
  import { untrack } from "svelte";
  import ArtworkImage from "./ArtworkImage.svelte";
  import { askAiErrorMessage } from "./lib/ask-ai-error";
  import { call } from "./lib/api";
  import { aiTextSegments, biographyLinkAction, biographySegments, type BiographyArtistLink, type BiographyEntities, type BiographySegment } from "./lib/artist-biography";
  import { biographyArticleUrl, biographyResolutionId, mergeBiographyEntities, resolveBiographyEntities } from "./lib/artist-biography-entities";
  import type { ArtistProfile, ArtistRef } from "./lib/artist-types";
  import type { Track } from "./lib/types";
  import { youtubeFeaturedArtist } from "./lib/track-display";
  let {track, loadArtist, onArtist, onArtistRef, onArtistName, onAiTextSetting, compact = false}: {
    track: Track; loadArtist: (track: Track) => Promise<ArtistProfile | null>;
    onArtist: () => void; onArtistRef?: (artist: ArtistRef) => void; onArtistName?: (name: string) => void;
    /** Where an AI text can be switched on; only given while that is possible and off. */
    onAiTextSetting?: () => void; compact?: boolean;
  } = $props();
  let profile = $state<ArtistProfile | null>(null);
  let loading = $state(false);
  let expanded = $state(false);
  const featuredArtist = $derived(youtubeFeaturedArtist(track));
  const identity = $derived(JSON.stringify([track.id, track.artist, track.title, track.isrc ?? "",
    (track.provenance as {radioMetadata?: {identifiers?: {isrc?: unknown}}} | null)?.radioMetadata?.identifiers?.isrc ?? ""]));
  const wikipediaSource = $derived(profile?.biographySource === "Wikipedia" ? profile.links.find(link => link.provider === "wikipedia" && link.label === "Wikipedia biography")?.url : undefined);
  const resolutionId = $derived(biographyResolutionId(profile));
  let resolved = $state<{id: string; names: BiographyEntities} | null>(null);
  const article = $derived(biographyArticleUrl(profile));
  let articleLinks = $state<{url: string; links: BiographyArtistLink[]} | null>(null);
  const biography = $derived(biographySegments(profile?.biography ?? "", profile?.biographySource,
    mergeBiographyEntities(profile?.biographyEntities, resolved && resolved.id === resolutionId ? resolved.names : null),
    articleLinks && articleLinks.url === article ? articleLinks.links : null));
  $effect(() => {
    const url = article;
    // Without an in-app destination the text stays plain, so there is nothing to look up.
    if (!url || !onArtistRef) return;
    const text = profile!.biography!;
    let current = true;
    void call<BiographyArtistLink[]>("resolve_artist_biography_links", {wikipediaUrl: url, text})
      .then(links => {if (current && Array.isArray(links)) articleLinks = {url, links};}).catch(() => {});
    return () => {current = false;};
  });
  $effect(() => {
    const id = resolutionId;
    if (!id) return;
    let current = true;
    void resolveBiographyEntities(id, discogsArtistId => call<BiographyEntities>("resolve_artist_biography_entities", {discogsArtistId}), () => current)
      .then(names => {if (names && current) resolved = {id, names};});
    return () => {current = false;};
  });
  let section = $state<HTMLElement>();
  let visible = $state(typeof IntersectionObserver === "undefined");
  $effect(() => {
    if (!section || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(entries => {visible = entries.some(entry => entry.isIntersecting);});
    observer.observe(section);
    return () => observer.disconnect();
  });
  /** The normal sources answered and have no text about this artist (a busy source is not an answer). */
  let nothingKnown = $state(false);
  let askedFor = "";
  const RETRY_AFTER = [3_000, 10_000, 30_000];
  /** Loads that ended without an answer, and whether another one is wanted. */
  let failures = $state(0);
  let waiting = $state(false);
  let attempt = $state(0);
  let aiError = $state("");
  let aiText = $state<{text: string; names?: string[] | null; model: string | null} | null>(null);
  const aiSegments = $derived(aiText ? aiTextSegments(aiText.text, onArtistName ? aiText.names ?? [] : [], [track.artist, profile?.artist.name, ...(profile?.aliases ?? [])]) : []);
  $effect(() => {
    identity;
    profile = null; expanded = false; nothingKnown = false; aiText = null; aiError = "";
    failures = 0; waiting = false; attempt = 0;
  });
  $effect(() => {
    identity; attempt;
    const current = untrack(() => track);
    loading = false;
    if (featuredArtist) return;
    loading = true;
    let cancelled = false;
    void loadArtist(current).then(value => {if (!cancelled) {profile = value; nothingKnown = !value?.biography; failures = 0; waiting = false;}})
      .catch(() => {
        if (cancelled) return;
        failures++;
        waiting = failures <= RETRY_AFTER.length;
        // Out of retries: no source will say more for now.
        if (!waiting) nothingKnown = true;
      }).finally(() => {if (!cancelled) loading = false;});
    return () => {cancelled = true;};
  });
  $effect(() => {
    // Only a card on screen retries.
    if (!waiting || !visible || loading) return;
    const timer = setTimeout(() => {waiting = false; attempt++;}, RETRY_AFTER[failures - 1]);
    return () => clearTimeout(timer);
  });
  $effect(() => {
    // Switched on in the meantime: ask again.
    const question = `${identity} ${!onAiTextSetting}`;
    if (!nothingKnown || !visible || askedFor === question) return;
    const current = untrack(() => track);
    if (!current.artist?.trim() || !current.title?.trim()) return;
    aiError = "";
    const asked = askedFor = question, about = identity;
    // The backend asks at most once per song and only when the owner allows it.
    void Promise.resolve(call<{text: string | null; names?: string[] | null; model: string | null} | null>("get_artist_ai_text", {track: {title: current.title.slice(0, 512), artist: current.artist.slice(0, 512),
      album: current.album?.slice(0, 512) ?? null, releaseDate: current.releaseDate?.slice(0, 40) ?? null, genre: current.genre?.slice(0, 160) ?? null, label: current.label?.slice(0, 160) ?? null}}))
      .then(found => {if (asked === askedFor && about === identity && nothingKnown && found?.text) aiText = {...found, text: found.text};}).catch(error => { if (asked === askedFor && about === identity && nothingKnown) aiError = askAiErrorMessage(error); });
  });
  function openLink(segment: BiographySegment) {
    const action = biographyLinkAction(segment, { artist: !!onArtistRef, artistName: !!onArtistName });
    if (action?.kind === "artist") onArtistRef!(action.artist);
    else if (action?.kind === "artistName") onArtistName!(action.name);
    else if (action?.kind === "url") void call("open_external_url", { url: action.url });
  }
  function browse() { if (profile && onArtistRef) onArtistRef(profile.artist.artist); else onArtist(); }
</script>
{#snippet linked(segments: BiographySegment[])}{#each segments as segment}{#if segment.url || segment.artist || segment.artistName}<button class="biography-link" onclick={() => openLink(segment)} onauxclick={(event) => { if (event.button === 1 && segment.url) { event.preventDefault(); void call("open_external_url", { url: segment.url }); } }}>{segment.text}</button>{:else}{segment.text}{/if}{/each}{/snippet}
<section bind:this={section} class="artist-information information-section" class:compact aria-label="Artist information">
  <h2>About the artist</h2>
  {#if profile?.imageUrl}<div class="portrait"><ArtworkImage urls={[profile.imageUrl]} /></div>{/if}
  <button class="artist-name" onclick={browse}>{profile?.artist.name ?? (track.artist || featuredArtist || "Find artist")}</button>
  {#if biography.length}<p class:clamped={!expanded}>{@render linked(biography)}</p><button class="subtle" onclick={() => expanded = !expanded}>{expanded ? "Show less" : "Read more"}</button>{#if profile?.biographySource}<small class="attribution">{#if wikipediaSource}<button class="source" onclick={() => void call("open_external_url", { url: wikipediaSource })}>Wikipedia ↗︎</button> · <button class="source" onclick={() => void call("open_external_url", { url: "https://creativecommons.org/licenses/by-sa/4.0/" })}>CC BY-SA ↗︎</button>{:else}{profile.biographySource}{/if}</small>{/if}
  {:else if featuredArtist}<p>Featured artist from the video title.</p>
  {:else if aiText}<p>{@render linked(aiSegments)}</p><small class="ai-note" data-testid="artist-ai-note">Written by AI, may contain mistakes{aiText.model ? ` · ${aiText.model}` : ""}</small>
  {:else if failures}<p role="status">{failures <= RETRY_AFTER.length ? "The music catalogs are not answering. Trying again…" : aiError || "The music catalogs are not answering. Try again later."}</p>{#if nothingKnown && onAiTextSetting}<button class="subtle ai-offer" data-testid="artist-ai-setting" onclick={onAiTextSetting}>Let AI write missing artist information…</button>{/if}
  {:else}<p>{loading ? "Loading artist information…" : aiError || "Artist information is not available for this recording."}</p>{#if nothingKnown && onAiTextSetting}<button class="subtle ai-offer" data-testid="artist-ai-setting" onclick={onAiTextSetting}>Let AI write missing artist information…</button>{/if}{/if}
  <button class="browse" onclick={browse}>Browse artist</button>
</section>
<style>
  .ai-offer{display:block;text-align:left}
  .ai-note{display:block;color:var(--muted);font-size:12px;margin:6px 0 10px;overflow-wrap:anywhere}
  .portrait{width:95px;height:95px;border-radius:var(--cover-round, 50%);overflow:hidden;margin-bottom:22px}.artist-name{display:block;max-width:100%;white-space:normal;overflow-wrap:anywhere;border:0;padding:0;background:transparent;color:var(--text);text-align:left;font-size:20px;font-weight:700;cursor:pointer}.source{border:0;background:transparent;color:inherit;padding:0;font:inherit;cursor:pointer;text-decoration:underline}.attribution{display:block;margin-top:12px;color:var(--muted)}.browse{margin-top:18px;background:var(--raised);color:var(--text);border:1px solid var(--line);border-radius:var(--preset-corner, 8px);padding:7px 12px}.compact .artist-name{font-size:14px}.compact .portrait{width:64px;height:64px;margin-bottom:12px}.compact .browse{font-size:12px}
</style>
