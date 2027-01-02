<script lang="ts">
  // The one Sort & filter panel for every list. Sections appear in a fixed order and only when the page's spec supports
  // them. The release range applies as a pair so partial edits never request a broader page.
  import type { Snippet } from "svelte";
  import { parseReleaseWindow, releaseWindowProblems } from "./lib/release-window";
  import MenuIcon from "./MenuIcon.svelte";
  import { gridCardPrefs, type GridCardSize } from "./lib/grid-card-prefs.svelte";
  import {
    LENGTH_PRESETS, SHOW_LABELS, chosenValues, lengthProblems, lengthState, lengthValues, SORT_LABELS, TYPE_LABELS, VIEW_LABELS, GROUP_LABELS, chooseSort, countLabel, defaultState, isDefault, saveAsDefaultForAll, toggleIn, toggleShow,
    type ExtraFilter, type ListFilterSpec, type ListFilterState,
  } from "./lib/list-filters";
  let { spec, filter = $bindable(), count, noun = "track", onchange, sourceControls, externalActive = false, onExternalReset, hideSort = false, noDefaults = false, onApply }: {
    /** A dialog's own list: no "use for all lists". */
    noDefaults?: boolean;
    /** With `spec.apply`: the host commits its copy and closes. */
    onApply?: () => void;
    /** The page draws sort in its toolbar (SortMenu), so the panel leaves the Sort section out. */
    hideSort?: boolean;
    /** Filters the page keeps outside the spec (a server, a date range): they keep Reset enabled and Reset clears them through `onExternalReset`. */
    externalActive?: boolean; onExternalReset?: () => void;
    /** Page-specific controls drawn inside the Source section (e.g. the library server picker). */
    sourceControls?: Snippet;
    spec: ListFilterSpec; filter: ListFilterState;
    /** Live result count shown at the bottom ("312 tracks"). */
    count?: number; noun?: string; onchange?: (filter: ListFilterState) => void;
  } = $props();
  const uid = $props.id();
  const CARD_SIZES: { id: GridCardSize; label: string }[] = [{ id: "small", label: "Small" }, { id: "medium", label: "Medium" }, { id: "large", label: "Large" }];
  let savedDefault = $state(false);
  function set(next: ListFilterState) { filter = next; savedDefault = false; onchange?.(next); }
  const extrasIn = (section: ExtraFilter["section"]) => (spec.extras ?? []).filter(extra => extra.section === section);
  const pristine = $derived(isDefault(spec, filter));
  const sources = $derived(spec.sources ?? []);
  // Only lists with a sort, view or grouping have anything to save as a default.
  const presentable = $derived(Boolean(spec.sorts?.length || spec.views?.length || spec.groups?.length));
  const typed = $derived(lengthValues(filter));
  const problem = $derived(lengthProblems(typed.min, typed.max));
  const typeLength = (min: string, max: string) => set({ ...filter, ...lengthState(min, max) });
  let releaseFromDraft = $state(""), releaseToDraft = $state("");
  let previouslyAppliedFrom = "", previouslyAppliedTo = "";
  $effect(() => {
    const appliedFrom = filter.releaseFrom ?? "", appliedTo = filter.releaseTo ?? "";
    if (appliedFrom === previouslyAppliedFrom && appliedTo === previouslyAppliedTo) return;
    previouslyAppliedFrom = releaseFromDraft = appliedFrom;
    previouslyAppliedTo = releaseToDraft = appliedTo;
  });
  const releaseProblem = $derived(releaseWindowProblems(releaseFromDraft, releaseToDraft));
  const releaseEdited = $derived(spec.release && (releaseFromDraft !== (filter.releaseFrom ?? "") || releaseToDraft !== (filter.releaseTo ?? "")));
  function applyRelease() {
    const window = parseReleaseWindow({ releaseFrom: releaseFromDraft, releaseTo: releaseToDraft });
    if (!window) return;
    releaseFromDraft = window.bounds.releaseFrom ?? "";
    releaseToDraft = window.bounds.releaseTo ?? "";
    set({ ...filter, releaseFrom: window.bounds.releaseFrom, releaseTo: window.bounds.releaseTo });
  }
  function releaseKey(event: KeyboardEvent) {
    if (event.key !== "Enter") return;
    event.preventDefault();
    if (releaseEdited) applyRelease();
  }
  const applyProblem = $derived(spec.apply?.problem?.(filter) ?? "");
  let typedValues = $state<Record<string, string>>({});
  /** What narrows a long drop-down. */
  let findValues = $state<Record<string, string>>({});
  function choose(extra: ExtraFilter, value: string) {
    // A comma separates the values, so a typed one cannot hold it.
    const next = value.replaceAll(",", " ").trim();
    if (!next) return;
    const chosen = chosenValues(filter, extra.id);
    const held = chosen.find(item => item.toLowerCase() === next.toLowerCase());
    set({ ...filter, extras: { ...filter.extras, [extra.id]: (held ? chosen.filter(item => item !== held) : [...chosen, next]).join(",") } });
  }
  function addTyped(extra: ExtraFilter) {
    const typed = typedValues[extra.id]?.trim() ?? "";
    if (!chosenValues(filter, extra.id).some(item => item.toLowerCase() === typed.toLowerCase())) choose(extra, typed);
    typedValues = { ...typedValues, [extra.id]: "" };
  }
  // A fixed-length number (a year) takes digits only; the field shows exactly what is filtered by.
  function typeExtra(extra: ExtraFilter, input: HTMLInputElement) {
    if (extra.input === "number" && extra.maxLength) input.value = input.value.replace(/\D/g, "").slice(0, extra.maxLength);
    set({ ...filter, extras: { ...filter.extras, [extra.id]: input.value } });
  }
  function arrow(event: KeyboardEvent) {
    // Arrow keys move through the sort radios.
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const radios = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>('[role="radio"]:not([aria-disabled="true"])')];
    const at = radios.indexOf(document.activeElement as HTMLElement);
    const next = radios[(at + (event.key === "ArrowDown" ? 1 : -1) + radios.length) % radios.length];
    if (next) { event.preventDefault(); next.focus(); next.click(); }
  }
</script>

{#snippet extras(section: ExtraFilter["section"])}
  {#each extrasIn(section) as extra (extra.id)}
    <div class="fp-extra" class:fp-inline={extra.inline} class:fp-half={extra.half} role="group" aria-label={extra.ariaLabel ?? extra.label}>
      <span class="fp-sub" class:sr-only={extra.unlabelled}>{extra.label}</span>
      {#if extra.multi}
        {@const chosen = chosenValues(filter, extra.id)}
        {@const short = !extra.multi.dropdown && (extra.chips || extra.choices.length <= 24)}
        {@const listed = short ? extra.choices : []}
        <div class="fp-chips">
          {#each chosen.filter(value => !listed.some(choice => choice.id.toLowerCase() === value.toLowerCase())) as value (value)}
            <button type="button" class="fp-chip" aria-pressed="true" onclick={() => choose(extra, value)}>{extra.choices.find(choice => choice.id === value)?.label ?? value} <MenuIcon name="close" size="1em" /></button>
          {/each}
          {#each listed as choice (choice.id)}
            <button type="button" class="fp-chip" aria-pressed={chosen.some(value => value.toLowerCase() === choice.id.toLowerCase())} onclick={() => choose(extra, choice.id)}>{choice.label}</button>
          {/each}
        </div>
        {#if !short && extra.multi.search}
          {@const wanted = (typedValues[extra.id] ?? "").trim().toLocaleLowerCase()}
          <input type="search" class="fp-input" autocomplete="off" placeholder={extra.placeholder ?? "Find…"} aria-label={`Find ${(extra.ariaLabel ?? extra.label).toLocaleLowerCase()}`} value={typedValues[extra.id] ?? ""}
            oninput={event => { typedValues = { ...typedValues, [extra.id]: event.currentTarget.value }; }} />
          <div class="fp-chips">
            {#each extra.choices.filter(choice => !chosen.includes(choice.id) && choice.label.toLocaleLowerCase().includes(wanted)).slice(0, 12) as choice (choice.id)}
              <button type="button" class="fp-chip" aria-pressed="false" onclick={() => { choose(extra, choice.id); typedValues = { ...typedValues, [extra.id]: "" }; }}>{choice.label}</button>
            {/each}
          </div>
        {:else if !short}
          {@const find = (findValues[extra.id] ?? "").trim().toLocaleLowerCase()}
          {#if extra.multi.dropdown && extra.choices.length > 24}
            <input type="search" class="fp-input" autocomplete="off" placeholder={`Find ${extra.label.toLocaleLowerCase()}…`} aria-label={`Find ${extra.label.toLocaleLowerCase()}`} value={findValues[extra.id] ?? ""}
              oninput={event => { findValues = { ...findValues, [extra.id]: event.currentTarget.value }; }} />
          {/if}
          <select class="fp-input" aria-label={extra.ariaLabel ?? extra.label} value="" onchange={event => { const value = event.currentTarget.value; event.currentTarget.value = ""; if (!chosen.includes(value)) choose(extra, value); }}>
            <option value="">{extra.placeholder ?? "Add…"}</option>
            {#each find ? extra.choices.filter(choice => choice.label.toLocaleLowerCase().includes(find)) : extra.choices as choice (choice.id)}<option value={choice.id} disabled={chosen.includes(choice.id)}>{choice.label}</option>{/each}
          </select>
        {/if}
        {#if extra.multi.custom}
          <div class="fp-add">
            <input type="text" class="fp-input" autocomplete="off" maxlength={extra.maxLength} placeholder={extra.placeholder} aria-label={extra.ariaLabel ?? extra.label} value={typedValues[extra.id] ?? ""}
              oninput={event => { typedValues = { ...typedValues, [extra.id]: event.currentTarget.value }; }}
              onkeydown={event => { if (event.key === "Enter") { event.preventDefault(); addTyped(extra); } }} />
            <button type="button" class="fp-chip" disabled={!typedValues[extra.id]?.trim()} onclick={() => addTyped(extra)}>Add</button>
          </div>
        {/if}
      {:else if extra.input}
        <input type="text" class="fp-input" class:fp-short={extra.maxLength} inputmode={extra.input === "number" ? "numeric" : undefined} autocomplete="off" maxlength={extra.maxLength} placeholder={extra.placeholder} aria-label={extra.ariaLabel ?? extra.label} value={filter.extras[extra.id] ?? extra.none ?? ""} oninput={event => typeExtra(extra, event.currentTarget)} />
      {:else if extra.select || extra.choices.length > 8 && !extra.chips}
        <select aria-label={extra.select ? extra.ariaLabel ?? extra.label : extra.label} value={filter.extras[extra.id] ?? extra.none ?? ""} onchange={event => set({ ...filter, extras: { ...filter.extras, [extra.id]: event.currentTarget.value } })}>
          {#each extra.choices as choice (choice.id)}<option value={choice.id}>{choice.label}</option>{/each}
        </select>
      {:else}
        <div class="fp-chips">
          {#each extra.choices as choice (choice.id)}
            <button type="button" class="fp-chip" aria-pressed={(filter.extras[extra.id] ?? extra.none ?? "") === choice.id}
              onclick={() => set({ ...filter, extras: { ...filter.extras, [extra.id]: choice.id } })}>{choice.label}</button>
          {/each}
        </div>
      {/if}
    </div>
  {/each}
{/snippet}

<div class="filter-panel" data-testid="filter-panel">
  {#if spec.sorts?.length && !hideSort}
    <section aria-labelledby={`${uid}-sort`}>
      <h3 id={`${uid}-sort`}>Sort</h3>
      <div class="fp-sort" role="radiogroup" aria-label="Sort by" tabindex="-1" onkeydown={arrow}>
        {#each spec.sorts.filter(option => !option.disabled || filter.sort === option.id) as option (option.id)}
          <button type="button" role="radio" class="fp-sort-row" aria-checked={filter.sort === option.id} aria-disabled={option.disabled ? "true" : undefined} data-sort={option.id} tabindex={filter.sort === option.id ? 0 : -1}
            onclick={() => { if (!option.disabled) set(chooseSort(filter, option.id)); }}>
            <span>{option.label ?? SORT_LABELS[option.id] ?? option.id}</span>{#if filter.sort === option.id}<span aria-hidden="true">✓</span>{/if}
          </button>
        {/each}
      </div>
      {#if !spec.sorts.find(option => option.id === filter.sort)?.fixed}
        <button type="button" class="fp-dir" aria-label={filter.dir === "asc" ? "Ascending" : "Descending"} aria-pressed={filter.dir === "desc"}
          onclick={() => set({ ...filter, dir: filter.dir === "asc" ? "desc" : "asc" })}>{filter.dir === "asc" ? "Ascending ↑" : "Descending ↓"}</button>
      {/if}
    </section>
  {/if}

  {#if spec.show?.length || extrasIn("show").length}
    <section aria-labelledby={`${uid}-show`}>
      <h3 id={`${uid}-show`} class:sr-only={!spec.show?.length}>Show</h3>
      <div class="fp-chips">
        {#each spec.show ?? [] as flag (flag)}
          <button type="button" class="fp-chip" aria-pressed={filter.show.includes(flag)} onclick={() => set(toggleShow(filter, flag))}>{SHOW_LABELS[flag]}</button>
        {/each}
      </div>
      {@render extras("show")}
    </section>
  {/if}

  {#if sources.length || extrasIn("source").length || sourceControls}
    <section aria-labelledby={`${uid}-source`}>
      <h3 id={`${uid}-source`} class:sr-only={!sources.length && !sourceControls}>Source</h3>
      <div class="fp-chips">
        {#each sources as source (source.id)}
          <button type="button" class="fp-chip" aria-pressed={filter.sources.includes(source.id)} onclick={() => set({ ...filter, sources: toggleIn(filter.sources, source.id) })}>{source.label}</button>
        {/each}
      </div>
      {@render extras("source")}
      {@render sourceControls?.()}
    </section>
  {/if}

  {#if spec.types?.length || extrasIn("type").length}
    <section aria-labelledby={`${uid}-type`}>
      <h3 id={`${uid}-type`} class:sr-only={!spec.types?.length}>Type</h3>
      <div class="fp-chips">
        {#each spec.types ?? [] as type (type)}
          <button type="button" class="fp-chip" aria-pressed={filter.types.includes(type)} onclick={() => set({ ...filter, types: toggleIn(filter.types, type) })}>{TYPE_LABELS[type]}</button>
        {/each}
      </div>
      {@render extras("type")}
    </section>
  {/if}

  {#if spec.length || extrasIn("length").length}
    <section aria-labelledby={`${uid}-length`}>
      <h3 id={`${uid}-length`} class:sr-only={!spec.length}>Length</h3>
      {#if spec.length}
        <div class="fp-chips">
          {#each LENGTH_PRESETS as preset (preset.id)}
            <button type="button" class="fp-chip" aria-pressed={filter.length === preset.id} onclick={() => set({ ...filter, length: filter.length === preset.id ? "" : preset.id, bounds: undefined })}>{preset.label}</button>
          {/each}
        </div>
        <div class="fp-range">
          <label><span>From</span><input type="text" class="fp-input" autocomplete="off" placeholder="mm:ss" aria-label="Minimum duration" aria-invalid={problem.min} aria-describedby={problem.message ? `${uid}-length-problem` : undefined} value={typed.min} oninput={event => typeLength(event.currentTarget.value, typed.max)} /></label>
          <label><span>To</span><input type="text" class="fp-input" autocomplete="off" placeholder="mm:ss" aria-label="Maximum duration" aria-invalid={problem.max} aria-describedby={problem.message ? `${uid}-length-problem` : undefined} value={typed.max} oninput={event => typeLength(typed.min, event.currentTarget.value)} /></label>
        </div>
        {#if problem.message}<p class="fp-problem" id={`${uid}-length-problem`} role="status">{problem.message}</p>{/if}
      {/if}
      {@render extras("length")}
    </section>
  {/if}

  {#if spec.release}
    <section aria-labelledby={`${uid}-released`}>
      <h3 id={`${uid}-released`}>Released</h3>
      <div class="fp-range">
        <label><span>From</span><input type="text" class="fp-input" autocomplete="off" placeholder="1985" aria-label="Released from"
          aria-invalid={releaseProblem.from} aria-describedby={`${uid}-released-help${releaseProblem.message ? ` ${uid}-released-error` : ""}`}
          bind:value={releaseFromDraft} onkeydown={releaseKey} /></label>
        <label><span>To</span><input type="text" class="fp-input" autocomplete="off" placeholder="2014-01-20" aria-label="Released to"
          aria-invalid={releaseProblem.to} aria-describedby={`${uid}-released-help${releaseProblem.message ? ` ${uid}-released-error` : ""}`}
          bind:value={releaseToDraft} onkeydown={releaseKey} /></label>
      </div>
      <p class="fp-release-help" id={`${uid}-released-help`}>Use a year, month or day. Dates match when their known period overlaps this range.</p>
      {#if releaseProblem.message}<p class="fp-problem" id={`${uid}-released-error`} role="status">{releaseProblem.message}</p>{/if}
      <button class="fp-release-apply secondary" type="button" disabled={!releaseEdited || Boolean(releaseProblem.message)} onclick={applyRelease}>Apply release range</button>
    </section>
  {/if}

  {#if (spec.views && spec.views.length > 1) || spec.gridCards}
    <section aria-labelledby={`${uid}-view`}>
      <h3 id={`${uid}-view`}>View</h3>
      {#if spec.views && spec.views.length > 1}
        <div class="fp-chips" role="radiogroup" aria-label="View">
          {#each spec.views as view (view)}
            <button type="button" role="radio" class="fp-chip" aria-checked={filter.view === view} onclick={() => set({ ...filter, view })}>{VIEW_LABELS[view] ?? view}</button>
          {/each}
        </div>
      {/if}
      {#if spec.gridCards}
        <div class="fp-extra" role="group" aria-label="Cards">
          <span class="fp-sub">Card size</span>
          <div class="fp-chips" role="radiogroup" aria-label="Card size">
            {#each CARD_SIZES as size (size.id)}
              <button type="button" role="radio" class="fp-chip" aria-checked={gridCardPrefs.size === size.id} onclick={() => { gridCardPrefs.size = size.id; }}>{size.label}</button>
            {/each}
          </div>
          <button type="button" class="fp-chip fp-detailed" aria-pressed={gridCardPrefs.detailed} onclick={() => { gridCardPrefs.detailed = !gridCardPrefs.detailed; }}>Detailed cards</button>
        </div>
      {/if}
    </section>
  {/if}

  {#if spec.groups && spec.groups.length > 1}
    <section aria-labelledby={`${uid}-group`}>
      <h3 id={`${uid}-group`}>Group</h3>
      <div class="fp-chips" role="radiogroup" aria-label="Group by">
        {#each spec.groups as group (group)}
          <button type="button" role="radio" class="fp-chip" aria-checked={filter.group === group} onclick={() => set({ ...filter, group })}>{GROUP_LABELS[group] ?? group}</button>
        {/each}
      </div>
    </section>
  {/if}

  <footer class="fp-footer" class:fp-pinned={Boolean(spec.apply && onApply)}>
    {#if spec.apply && onApply}
      {#if applyProblem}<p class="fp-problem" role="status">{applyProblem}</p>{/if}
      <button type="button" class="primary fp-apply" disabled={Boolean(applyProblem)} onclick={onApply}>{spec.apply.label}</button>
    {/if}
    {#if count !== undefined && !spec.apply}<span class="fp-count" aria-live="polite">{countLabel(count, noun)}</span>{/if}
    {#if !noDefaults && presentable}<button type="button" class="fp-link" title="Saves the sort order, view and grouping. Filters, including length, are not saved." onclick={() => { saveAsDefaultForAll(filter); savedDefault = true; }}>{savedDefault ? "Saved as default" : "Use this sort and view for all lists"}</button>{/if}
    <button type="button" class="fp-reset" disabled={pristine && !externalActive && !filter.bounds && !releaseEdited} onclick={() => { releaseFromDraft = releaseToDraft = ""; set(defaultState(spec)); onExternalReset?.(); }}>Reset</button>
  </footer>
</div>

<style>
  .filter-panel { display: grid; gap: 14px; min-width: 0; }
  section { display: grid; gap: 8px; min-width: 0; }
  h3 { margin: 0; font-size: 12px; font-weight: 600; letter-spacing: .04em; text-transform: uppercase; color: var(--muted); }
  .fp-sub { color: var(--muted); font-size: 12px; }
  .fp-sort { display: grid; }
  .fp-sort-row { display: flex; align-items: center; justify-content: space-between; min-height: 40px; margin: 0; padding: 0 8px; border: 0; border-radius: var(--preset-corner, 8px); background: transparent; color: var(--text); font: inherit; text-align: left; }
  .fp-sort-row[aria-disabled="true"] { opacity: .5; }
  .fp-sort-row[aria-checked="true"] { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .fp-dir { justify-self: start; min-height: 36px; margin: 0; }
  .fp-chips { display: flex; flex-wrap: wrap; gap: 6px; }
  /* The app's chip (same as the header toggles): outlined, accent fill when on. */
  .fp-chip { min-height: 36px; margin: 0; padding: 0 12px; border-radius: var(--preset-corner, var(--button-round, 18px)); background: transparent; border-color: var(--line); }
  .fp-chip[aria-pressed="true"], .fp-chip[aria-checked="true"] { background: var(--accent); border-color: transparent; color: var(--accent-ink); }
  .fp-extra { display: grid; gap: 6px; }
  .fp-detailed { justify-self: start; }
  .fp-inline { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; }
  .fp-extra select { max-width: 100%; }
  section:has(> .fp-half) { display: flex; flex-wrap: wrap; align-items: center; column-gap: 12px; }
  section:has(> .fp-half) > :global(*) { flex: 1 0 100%; }
  section:has(> .fp-half) > .fp-half { display: flex; flex: 0 1 auto; align-items: center; gap: 6px; }
  /* The phone sheet gives its selects no least width, which cut a year off. */
  .fp-half select { min-width: 6.5em !important; }
  .fp-short { width: 7rem; }
  .fp-add { display: flex; gap: 6px; }
  .fp-add .fp-input { flex: 1; }
  .fp-apply { min-height: 44px; margin: 0; }
  .fp-range { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 8px; }
  .fp-range label { display: grid !important; gap: 4px; justify-items: stretch !important; margin: 0; color: var(--muted); font-size: 12px; }
  .fp-input { box-sizing: border-box; width: 100%; min-width: 0; min-height: 36px; margin: 0; padding: 0 10px; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); background: var(--base, transparent); color: var(--text); font: inherit; }
  /* Inside the sheet and popover an outside focus ring is clipped at the edge. */
  .fp-input:focus-visible { outline-offset: -2px; }
  .fp-input[aria-invalid="true"] { border-color: var(--danger, #e79a93); }
  .fp-release-help { margin: 0; color: var(--muted); font-size: 12px; }
  /* "Show results" stays in reach while the choices scroll. */
  .fp-pinned { position: sticky; bottom: 0; z-index: 1; flex-wrap: wrap; padding-block: 6px 0; background: var(--panel, var(--surface)); }
  .fp-pinned .fp-apply { flex: 1 1 0; min-width: 0; }
  .fp-pinned .fp-problem { flex: 1 1 100%; }
  .fp-release-apply { justify-self: start; min-height: 44px; }
  .fp-problem { margin: 0; color: var(--danger, #e79a93); font-size: 12px; }
  .fp-footer { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; border-top: 1px solid var(--line); padding-top: 8px; }
  .fp-count { flex: 1 1 100%; color: var(--muted); font-size: 13px; }
  .fp-link { flex: 1 1 auto; margin: 0; min-height: 36px; border: 0; background: none; color: var(--accent); text-align: left; padding: 0; }
  .fp-reset { margin: 0; min-height: 36px; }
  @media (max-width: PHONE_MAX_WIDTH), (pointer: coarse) and (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .fp-chip, .fp-dir, .fp-reset, .fp-link { min-height: 44px; }
    .fp-sort-row { min-height: 48px; }
    .filter-panel { gap: 8px; }
    section { gap: 4px; }
    .fp-extra { gap: 4px; }
    .fp-extra select, .fp-input { min-height: 44px; font-size: 1rem; }
  }
</style>
