<script lang="ts">
  // The one sort control for every list: an icon button (highlighted when the order is not the default, with a small
  // direction arrow) that opens a compact dropdown (a bottom sheet on a phone). Direction is a segmented control at the
  // top, fields below in groups. Tapping the active field flips the direction. Used by ListHeader (via the filter spec)
  // and the queue's "Sort upcoming".
  import { isPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { sortDirectionLabels, sortGroupOf, SORT_GROUPS, type SortMenuOption } from "./lib/sort-menu";
  let { options, field, dir, defaultField, defaultDir = "asc", onchange, label = "Sort" }: {
    options: SortMenuOption[]; field: string; dir: "asc" | "desc"; defaultField?: string; defaultDir?: "asc" | "desc";
    onchange: (field: string, dir: "asc" | "desc") => void; label?: string;
  } = $props();
  const phone = $derived(isPhone());
  const uid = $props.id();
  let open = $state(false);
  let trigger = $state<HTMLButtonElement>();
  let menu = $state<HTMLDivElement>();
  const current = $derived(options.find(option => option.id === field));
  const labels = $derived(sortDirectionLabels(field));
  const summary = $derived(`${label}: ${current?.label ?? field}, ${dir === "asc" ? labels.asc : labels.desc}`.toLowerCase().replace(/^./, ch => ch.toUpperCase()));
  const changed = $derived(Boolean(defaultField) && (field !== defaultField || dir !== defaultDir));
  const groups = $derived.by(() => {
    const out = new Map<string, SortMenuOption[]>();
    for (const option of options) {
      const group = option.group ?? (/^original|source order/i.test(option.label) ? "Basic" : sortGroupOf(option.id));
      out.set(group, [...(out.get(group) ?? []), option]);
    }
    return [...out.entries()].sort((a, b) => SORT_GROUPS.indexOf(a[0]) - SORT_GROUPS.indexOf(b[0]));
  });
  function pick(option: SortMenuOption) {
    if (option.disabled) return;
    if (option.id === field) onchange(field, dir === "asc" ? "desc" : "asc");
    else onchange(option.id, option.defaultDir ?? sortDirectionLabels(option.id).defaultDir);
  }
  function close() { open = false; trigger?.focus(); }
</script>

<svelte:window onkeydown={event => { if (!phone && open && event.key === "Escape") { event.preventDefault(); close(); } }}
  onpointerdown={event => { if (!phone && open && event.target instanceof Node && !menu?.contains(event.target) && !trigger?.contains(event.target)) open = false; }} />

{#snippet body()}
  <div class="sm-dir" role="group" aria-label="Sort direction">
    <button type="button" aria-pressed={dir === "asc"} onclick={() => onchange(field, "asc")}>{labels.asc}</button>
    <button type="button" aria-pressed={dir === "desc"} onclick={() => onchange(field, "desc")}>{labels.desc}</button>
  </div>
  <div class="sm-groups" role="radiogroup" aria-label="Sort by">
    {#each groups as [group, items] (group)}
      <div class="sm-group" role="presentation">
        <span class="sm-heading" id={`${uid}-${group}`}>{group}</span>
        {#each items as option (option.id)}
          <button type="button" role="radio" class="sm-row" aria-checked={option.id === field} aria-disabled={option.disabled ? "true" : undefined} data-sort={option.id}
            onclick={() => pick(option)}><span>{option.label}</span>{#if option.id === field}<span aria-hidden="true">✓</span>{/if}</button>
        {/each}
      </div>
    {/each}
  </div>
{/snippet}

<span class="sort-menu">
  <button type="button" class="icon-button sort-menu-button" class:active={changed} aria-label={summary} title={summary} aria-haspopup="dialog" aria-expanded={open} bind:this={trigger} onclick={() => open = !open}>
    <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h10M4 12h7M4 17h4" /><path d="M18 5v14M15 16l3 3 3-3" class:flip={dir === "asc"} /></svg>
    <span class="sm-arrow" aria-hidden="true">{dir === "asc" ? "↑" : "↓"}</span>
  </button>
  {#if !phone}
    <div class="sm-popover" bind:this={menu} role="dialog" aria-label={label} hidden={!open}>{@render body()}</div>
  {/if}
</span>
{#if open && phone}<PhoneSheet label={label} title={label} onClose={close} closeLabel="Done" closeX footer={false}>{@render body()}</PhoneSheet>{/if}

<style>
  .sort-menu { position: relative; flex: none; display: inline-flex; }
  .sort-menu-button { position: relative; --btn-height: 44px; height: 44px; }
  .sort-menu-button.active { color: var(--accent); border-color: var(--accent); }
  .sm-arrow { position: absolute; right: 3px; bottom: 2px; font-size: .65rem; line-height: 1; color: var(--accent); }
  .flip { transform-origin: 18px 12px; transform: scaleY(-1); }
  .sm-popover[hidden] { display: none; }
  .sm-popover { position: absolute; z-index: 30; top: 100%; right: 0; margin-top: 6px; display: flex; flex-direction: column; gap: 8px; width: min(26rem, calc(100vw - 16px)); box-sizing: border-box; padding: 10px; background: var(--panel, #1b1d20); color: var(--text); border: 1px solid var(--border, #383d43); border-radius: 8px; }
  .sm-dir { display: grid; grid-template-columns: 1fr 1fr; gap: 2px; padding: 2px; border-radius: 8px; background: color-mix(in srgb, var(--muted) 14%, transparent); }
  .sm-dir button { min-height: 34px; border: 0; border-radius: 6px; background: transparent; color: var(--text); font: inherit; }
  .sm-dir button[aria-pressed="true"] { background: var(--accent); color: var(--on-accent, #000); }
  .sm-groups { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 6px 10px; }
  .sm-group { display: grid; align-content: start; }
  .sm-heading { padding: 4px 8px 2px; font-size: .7rem; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
  .sm-row { min-width: 0; gap: 6px; display: flex; align-items: center; justify-content: space-between; min-height: 34px; padding: 0 8px; border: 0; border-radius: 6px; background: transparent; color: var(--text); font: inherit; text-align: left; }
  .sm-row > span:first-child { min-width: 0; overflow-wrap: anywhere; }
  .sm-row[aria-checked="true"] { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .sm-row[aria-disabled="true"] { opacity: .5; }
  :global(.phone-sheet) .sm-groups { grid-template-columns: 1fr; }
  :global(.phone-sheet) .sm-row { min-height: 48px; }
  :global(.phone-sheet) .sm-dir button { min-height: 44px; }
</style>
