<script lang="ts">
  import EmptyState from "./EmptyState.svelte";
  import type { Candidate, LocalAsset } from "./lib/types";
  import { bestCandidate, candidateBadges, candidateFormatsLabel, candidateSizeLabel, filterBySources, filterCandidates, groupDownloadCandidates, providerLabel, sourceChips, whyBest, type CandidateFilters, type CandidateSort } from "./lib/download-source-chooser";
  import { type SortDirection } from "./lib/track-sort";
  import { durationRange, lengthState, lengthValues, type ListFilterSpec, type ListFilterState } from "./lib/list-filters";
  import ListHeader from "./ListHeader.svelte";
  import TrackFiles from "./TrackFiles.svelte";

  let {
    soulseekSuggestion, candidates = [], selected = null, loading = false, onSelect,
    preferredProvider = "", providerOrder = [], selectedFormatId, soulseekStatus = "", existingFiles = [], preferredAssetId = null, onPreferred, onReplace, foldAfter = 0,
  }: {
    soulseekSuggestion?: string;
    candidates?: Candidate[];
    selected?: Candidate | null;
    loading?: boolean;
    onSelect: (candidate: Candidate) => void;
    preferredProvider?: string;
    providerOrder?: string[];
    selectedFormatId?: string;
    soulseekStatus?: string;
    existingFiles?: LocalAsset[];
    preferredAssetId?: string | null;
    onPreferred?: (assetId: string) => void;
    onReplace?: (assetId: string) => void;
    /** Show this many sources per provider before a "Show more" fold (0 shows all). */
    foldAfter?: number;
  } = $props();

  let sort = $state<CandidateSort>("match");
  let direction = $state<SortDirection>("asc");
  let minimumDuration = $state("");
  let maximumDuration = $state("");
  let filters = $state<CandidateFilters>({});
  let expanded = $state<Record<string, boolean>>({});
  /** Providers the user picked as chips; empty means all sources. */
  let chosenSources = $state<string[]>([]);
  /** The user's own open/closed choice per provider section; absent means the default. */
  let sectionOpen = $state<Record<string, boolean>>({});
  // Everything except the source chips, so each chip's count reflects the other filters.
  const filtered = $derived.by(() => {
    const { minDurationSeconds: lower, maxDurationSeconds: upper } = durationRange(minimumDuration, maximumDuration);
    return filterCandidates(candidates, filters).filter(candidate => {
      if (lower === undefined && upper === undefined) return true;
      const duration = candidate.durationSeconds;
      if (typeof duration !== "number" || !Number.isFinite(duration) || duration < 0) return false;
      return (lower === undefined || duration >= lower) && (upper === undefined || duration <= upper);
    });
  });
  const chips = $derived(sourceChips(filtered, [preferredProvider, ...providerOrder].filter(Boolean)));
  const visibleCandidates = $derived(filterBySources(filtered, chosenSources));
  const suggestion = $derived(visibleCandidates.find(row => row.provider === "slskd" && row.id === soulseekSuggestion));
  const best = $derived(suggestion ?? bestCandidate(visibleCandidates));
  const groups = $derived(groupDownloadCandidates(visibleCandidates, { preferredProvider, providerOrder, sort, direction }));
  // The shared Sort & filter controls in their compact form; the list has no text field of its own.
  const YES_NO = (yes: string) => [{ id: "", label: "Any" }, { id: "yes", label: yes }];
  const filterSpec: ListFilterSpec = $derived({
    id: "download-sources", defaultSort: "match", length: true,
    sorts: [{ id: "match", label: "Match", fixed: true }, { id: "quality", label: "Quality", fixed: true }, { id: "size", label: "Size", fixed: true }, { id: "availability", label: "Availability", fixed: true }, { id: "duration", label: "Duration" }],
    sources: chips.map(chip => ({ id: chip.provider, label: `${chip.label} · ${chip.count}` })),
    extras: [
      { id: "lossless", label: "Quality", section: "show", none: "", choices: YES_NO("Lossless only") },
      { id: "freeSlot", label: "Upload slot", section: "show", none: "", choices: YES_NO("Free slot only") },
      { id: "minBitrate", label: "Minimum bitrate (kbps)", section: "show", choices: [], input: "number" },
      { id: "maxSizeMb", label: "Maximum size (MB)", section: "show", choices: [], input: "number" },
      { id: "maxQueue", label: "Maximum queue length", section: "show", choices: [], input: "number" },
      { id: "user", label: "User or uploader", section: "source", choices: [], input: "text" },
    ],
  });
  const filterState: ListFilterState = $derived({
    sort, dir: direction, show: [], sources: chosenSources, types: [], view: "", group: "", ...lengthState(minimumDuration, maximumDuration),
    extras: { lossless: filters.losslessOnly ? "yes" : "", freeSlot: filters.freeSlotOnly ? "yes" : "", minBitrate: filters.minBitrate ?? "", maxSizeMb: filters.maxSizeMb ?? "", maxQueue: filters.maxQueue ?? "", user: filters.user ?? "" },
  });
  function setFilterState(next: ListFilterState) {
    sort = next.sort as CandidateSort; direction = next.dir; chosenSources = next.sources;
    ({ min: minimumDuration, max: maximumDuration } = lengthValues(next));
    const { lossless, freeSlot, minBitrate, maxSizeMb, maxQueue, user } = next.extras;
    filters = { losslessOnly: lossless === "yes", freeSlotOnly: freeSlot === "yes", minBitrate, maxSizeMb, maxQueue, user };
  }
  function same(a: Candidate | null, b: Candidate | null) {
    return !!a && !!b && (a === b || (a.provider === b.provider && a.id === b.id));
  }
  function isSelected(candidate: Candidate) { return same(selected, candidate); }
  function isOpen(provider: string, group: Candidate[]) {
    return sectionOpen[provider] ?? (best?.provider === provider || group.some(isSelected));
  }
  function qualityDetails(candidate: Candidate) {
    const formats = candidate.formats ?? [];
    const bitrate = formats.find((format) => typeof format.bitrate === "number" && format.bitrate > 0)?.bitrate ?? candidate.source?.bitrate_kbps;
    const sampleRate = formats.find((format) => typeof format.sampleRate === "number" && format.sampleRate > 0)?.sampleRate;
    return { bitrate, sampleRate, lossless: formats.some((format) => format.lossless) };
  }
  const duration = (seconds: number) => `${Math.floor(seconds / 60)}:${String(Math.floor(seconds % 60)).padStart(2, "0")}`;
</script>

{#snippet row(candidate: Candidate, pinned: boolean)}
  {@const facts = qualityDetails(candidate)}
  <button class="candidate" class:selected={isSelected(candidate)} class:pinned aria-pressed={isSelected(candidate)} onclick={() => onSelect(candidate)}>
    <span class="candidate-main">
      <strong>{candidate.title || candidate.source?.filename || providerLabel(candidate.provider)}</strong>
      <span class="candidate-meta">
        {#if candidate.uploader}<span>{candidate.uploader}</span>{/if}
        {#if candidate.durationSeconds}<span>{duration(candidate.durationSeconds)}</span>{/if}
        {#if candidate.provider === "bandcamp"}
          <span>MP3 · 128 kbps · Bandcamp stream</span>
        {:else}
          {#if candidateFormatsLabel(candidate)}<span>{candidateFormatsLabel(candidate)}</span>{/if}
          {#if facts.bitrate}<span>{Math.round(facts.bitrate)} kbps</span>{/if}
          {#if facts.sampleRate}<span>{(facts.sampleRate / 1000).toFixed(facts.sampleRate % 1000 ? 1 : 0)} kHz</span>{/if}
          {#if facts.lossless}<span class="lossless">Lossless listed{#if candidate.source?.kind === "soulseek"}{" "}· unverified{/if}</span>{/if}
        {/if}
        <span class="size">{candidateSizeLabel(candidate, isSelected(candidate) ? selectedFormatId : undefined)}</span>
      </span>
      <span class="badges">{#each candidateBadges(candidate) as badge (badge.label)}<span class={`badge ${badge.tone}`}>{badge.label}</span>{/each}</span>
      {#if pinned && !suggestion}<span class="why">{whyBest(candidate)}</span>{/if}
    </span>
  </button>
{/snippet}

<section class="source-chooser" aria-label="Download sources">
  {#if existingFiles.length}
    <TrackFiles assets={existingFiles} {preferredAssetId} onPreferred={onPreferred} onReplace={onReplace} verifyPresence={existingFiles.some(file => "presence" in file)} compact />
  {/if}

  <div class="chooser-heading">
    <div><h3>Available sources</h3><span>{visibleCandidates.length} {visibleCandidates.length === 1 ? "source" : "sources"}</span></div>
    <ListHeader compact listName="download sources" ariaLabel="Filter download sources" sortName="Sort download sources" spec={filterSpec} bind:filter={() => filterState, setFilterState} resultCount={visibleCandidates.length} noun="source" />
  </div>

  {#if soulseekStatus}<p class="source-status" role="status">{soulseekStatus}</p>{/if}
  {#if candidates.length === 0 && !loading}<EmptyState tag="p" title="No sources found yet." />{:else if !visibleCandidates.length && !loading}<EmptyState tag="p" title="No sources match these filters." />{/if}

  {#if best}
    {@const label = suggestion ? "AI suggestion" : "Best match"}
    <div class="best-pick" aria-label={label}>
      <span class="best-label">{label}</span>
      {@render row(best, true)}
    </div>
  {/if}

  {#each groups as group (group.provider)}
    {@const rest = group.candidates.filter(candidate => !same(candidate, best))}
    {@const open = isOpen(group.provider, group.candidates)}
    {@const limit = foldAfter - (rest.length < group.candidates.length ? 1 : 0)}
    <section class="provider-group" aria-label={`${group.provider} sources`}>
      <h4><button type="button" class="section-toggle" aria-expanded={open} onclick={() => (sectionOpen = { ...sectionOpen, [group.provider]: !open })}>
        <span class="caret" aria-hidden="true">{open ? "▾" : "▸"}</span>{providerLabel(group.provider)}<span class="count">{group.candidates.length}</span>{#if group.provider === preferredProvider}<span class="preferred">Preferred</span>{/if}{#if !open && group.candidates[0]}<span class="peek">best: {group.candidates[0].confidence || "?"} match</span>{/if}</button></h4>
      {#if open}
        {#each (foldAfter > 0 && !expanded[group.provider] ? rest.slice(0, limit) : rest) as candidate (`${candidate.provider}:${candidate.id}`)}
          {@render row(candidate, false)}
        {/each}
        {#if foldAfter > 0 && rest.length > limit}
          <button type="button" class="fold-toggle" aria-expanded={!!expanded[group.provider]} onclick={() => expanded = { ...expanded, [group.provider]: !expanded[group.provider] }}>{expanded[group.provider] ? "Show fewer" : `Show ${rest.length - limit} more`}</button>
        {/if}
      {/if}
    </section>
  {/each}
  {#if loading}<p class="loading" role="status"><span class="spinner" aria-hidden="true"></span>Searching for more sources…</p>{/if}
</section>

<style>
  .source-chooser{container-type:inline-size;min-width:0;display:grid;gap:8px;color:var(--text)}
  .chooser-heading{display:flex;align-items:center;justify-content:space-between;gap:10px}.chooser-heading>div{display:flex;align-items:baseline;gap:8px;min-width:0}.chooser-heading h3{margin:0;font-size:13px}.chooser-heading>div>span{color:var(--muted);font-size:11px}
  .source-status{margin:0;color:var(--muted);font-size:11px}
  .best-pick{display:grid;gap:4px}.best-label{color:var(--accent);font-size:10px;font-weight:650;letter-spacing:.06em;text-transform:uppercase}
  .provider-group{display:grid;gap:5px;min-width:0}.provider-group h4{margin:2px 0 0;font-size:11px}
  .section-toggle{display:flex;align-items:center;gap:7px;width:100%;min-height:34px;padding:4px 6px;border:0;border-radius:var(--preset-corner, 7px);background:transparent;color:var(--muted);font:inherit;font-size:11px;font-weight:650;letter-spacing:.04em;text-align:left;text-transform:uppercase;cursor:pointer}.section-toggle:hover{background:var(--raised)}.caret{width:10px}.count{padding:1px 7px;border-radius:var(--preset-corner, 99px);background:var(--raised);color:var(--text);letter-spacing:0}.preferred{padding:2px 6px;border-radius:var(--preset-corner, 99px);background:color-mix(in srgb,var(--accent) 16%,transparent);color:var(--accent);font-size:9px;letter-spacing:0;text-transform:none}.peek{margin-left:auto;font-weight:500;letter-spacing:0;text-transform:none}
  .fold-toggle{justify-self:start;padding:4px 10px;border:1px solid var(--line);border-radius:var(--preset-corner, 8px);background:transparent;color:var(--muted);font-size:11px;cursor:pointer}
  .candidate{display:block;width:100%;min-width:0;padding:7px 10px;border:1px solid var(--line);border-radius:var(--preset-corner, 9px);background:var(--surface);color:var(--text);text-align:left;cursor:pointer}.candidate:hover{background:var(--raised)}.candidate.selected{border-color:var(--accent);box-shadow:inset 0 0 0 1px var(--accent);background:color-mix(in srgb,var(--accent) 7%,var(--surface))}
  .candidate-main{display:grid;gap:3px;min-width:0}.candidate-main>strong{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:12px;font-weight:600}.candidate-meta{display:flex;flex-wrap:wrap;gap:2px 8px;color:var(--muted);font-size:10px}.candidate .lossless{color:var(--accent)}.candidate .size{color:var(--text)}
  .badges{display:flex;flex-wrap:wrap;gap:4px}.badge{padding:1px 7px;border-radius:var(--preset-corner, 99px);background:var(--raised);color:var(--muted);font-size:9px;white-space:nowrap}.badge.good{background:color-mix(in srgb,var(--accent) 16%,transparent);color:var(--accent)}.badge.warn{background:color-mix(in srgb,#d9a441 20%,transparent);color:#d9a441}
  .why{color:var(--muted);font-size:10px}
  .loading{display:flex;align-items:center;gap:8px;margin:0;padding:11px;border:1px dashed var(--line);border-radius:var(--preset-corner, 8px);color:var(--muted);font-size:11px}.spinner{width:12px;height:12px;border:2px solid var(--line);border-top-color:var(--accent);border-radius:50%;animation:spin .8s linear infinite}@keyframes spin{to{transform:rotate(360deg)}}
  @container (max-width:420px){.chooser-heading>div{display:grid;gap:2px}}
  @media(prefers-reduced-motion:reduce){.spinner{animation:none}}
</style>
