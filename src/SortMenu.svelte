<script lang="ts">
  // The one sort control for every list: an icon button (highlighted when the order is not the default; of its two
  // arrows the strong one is the direction in use) that opens a compact dropdown (a bottom sheet on a phone). Direction is a segmented control at the
  // top, fields below in groups. Tapping the active field flips the direction. Used by ListHeader (via the filter spec)
  // and the queue's "Sort upcoming".
  import { isPhone } from "./lib/phone.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { dismissable } from "./lib/dismiss";
  import { placePopover, popoverBottom } from "./lib/popover-place";
  import { sortDirectionLabels, sortGroupOf, SORT_GROUPS, type SortMenuOption } from "./lib/sort-menu";
  let { options, field, dir, defaultField, defaultDir = "asc", onchange, label = "Sort", showOrder = false, disabled = false }: {
    /** Nothing here can be sorted: the button keeps its place. */
    disabled?: boolean;
    /** Also write the current order beside the icon. */
    showOrder?: boolean;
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
  const oneWay = $derived(Boolean(current?.fixed) || ["original", "order", "sourceOrder", "position"].includes(field));
  const summary = $derived(`${label}: ${current?.label ?? field}${current?.fixed ? "" : `, ${dir === "asc" ? labels.asc : labels.desc}`}`.toLowerCase().replace(/^./, ch => ch.toUpperCase()));
  const changed = $derived(Boolean(defaultField) && (field !== defaultField || dir !== defaultDir));
  const groups = $derived.by(() => {
    const out = new Map<string, SortMenuOption[]>();
    // Fields the data cannot be sorted by are not offered at all (only the active one stays, so the selection reads true).
    for (const option of options.filter(option => !option.disabled || option.id === field)) {
      const group = option.group ?? (/^original|source order/i.test(option.label) ? "Basic" : sortGroupOf(option.id));
      out.set(group, [...(out.get(group) ?? []), option]);
    }
    return [...out.entries()].sort((a, b) => SORT_GROUPS.indexOf(a[0]) - SORT_GROUPS.indexOf(b[0]));
  });
  function pick(option: SortMenuOption) {
    if (option.disabled) return;
    if (option.id === field && !option.fixed) onchange(field, dir === "asc" ? "desc" : "asc");
    else if (option.id !== field) onchange(option.id, option.defaultDir ?? sortDirectionLabels(option.id).defaultDir);
    // A list of preset orders has no direction to adjust after making a choice.
    if (option.fixed && enabled.every(item => item.fixed)) close();
  }
  function close() { open = false; trigger?.focus(); }
  // A click outside only closes this: it must not also play the song row underneath.
  $effect(() => open && !phone && menu ? dismissable(menu, { onDismiss: () => { open = false; }, back: false, restoreFocus: () => trigger }).destroy : undefined);
  const enabled = $derived(options.filter(option => !option.disabled));
  // Only one field is in the tab order (the active one, else the first available): arrows move within the group.
  const tabField = $derived(enabled.some(option => option.id === field) ? field : enabled[0]?.id);
  const currentDisabled = $derived(Boolean(current?.disabled));
  function setDir(next: "asc" | "desc") { if (!currentDisabled) onchange(field, next); }
  function arrows(event: KeyboardEvent, selector: string, keys: [string, string]) {
    if (event.key !== keys[0] && event.key !== keys[1]) return;
    const items = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLElement>(selector)].filter(el => el.getAttribute("aria-disabled") !== "true");
    if (!items.length) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    const step = event.key === keys[1] ? 1 : -1;
    event.preventDefault();
    items[(at + step + items.length) % items.length]!.focus();
  }
  function triggerKey(event: KeyboardEvent) {
    if (event.key === "ArrowDown" && !open) { event.preventDefault(); open = true; }
  }
  // Floating placement (same mechanism as the list-options popover): top layer, clamped to the viewport, scrolls when tall.
  const canPopover = typeof HTMLElement !== "undefined" && typeof HTMLElement.prototype.showPopover === "function";
  let floating = $state(false), menuTop = $state(0), menuLeft = $state(0), menuMax = $state(0);
  function position() {
    if (!floating || !trigger || !menu || !open) return;
    const panel = menu.getBoundingClientRect();
    const at = placePopover(trigger.getBoundingClientRect(), { width: panel.width, height: panel.height + menu.scrollHeight - menu.clientHeight },
      { width: window.innerWidth, bottom: popoverBottom(trigger) }, 6);
    menuLeft = at.left; menuTop = at.top; menuMax = at.maxHeight;
  }
  $effect(() => {
    if (phone || !menu || typeof menu.showPopover !== "function") return;
    floating = true;
    if (!open) { if (menu.matches(":popover-open")) menu.hidePopover(); return; }
    menu.showPopover();
    position();
    const observer = new ResizeObserver(position);
    observer.observe(menu);
    return () => observer.disconnect();
  });
  // Opening moves focus to the active field so the keyboard can continue from there.
  $effect(() => { if (open && !phone && menu) menu.querySelector<HTMLElement>('[role="radio"][tabindex="0"]')?.focus(); });
</script>

<svelte:window onresize={position} onscroll={position} />

{#snippet body()}
  <div class="sm-dir" class:sm-dir-hidden={oneWay} role="group" aria-label="Sort direction" tabindex="-1" onkeydown={event => arrows(event, "button", ["ArrowLeft", "ArrowRight"])}>
    <button type="button" aria-pressed={dir === "asc"} aria-disabled={currentDisabled ? "true" : undefined} onclick={() => setDir("asc")}>{labels.asc}</button>
    <button type="button" aria-pressed={dir === "desc"} aria-disabled={currentDisabled ? "true" : undefined} onclick={() => setDir("desc")}>{labels.desc}</button>
  </div>
  <div class="sm-groups" role="radiogroup" aria-label="Sort by" tabindex="-1" onkeydown={event => arrows(event, '[role="radio"]', ["ArrowUp", "ArrowDown"])}>
    {#each groups as [group, items] (group)}
      <div class="sm-group" role="presentation">
        <span class="sm-heading" id={`${uid}-${group}`}>{group}</span>
        {#each items as option (option.id)}
          <button type="button" role="radio" class="sm-row" aria-checked={option.id === field} aria-disabled={option.disabled ? "true" : undefined} data-sort={option.id} tabindex={option.id === tabField ? 0 : -1}
            onclick={() => pick(option)}><span>{option.label}</span>{#if option.id === field}<span aria-hidden="true">✓</span>{/if}</button>
        {/each}
      </div>
    {/each}
  </div>
{/snippet}

<span class="sort-menu">
  <button type="button" class="icon-button sort-menu-button" class:with-order={showOrder} class:active={changed} aria-label={summary} title={summary} aria-haspopup="dialog" aria-expanded={open} {disabled} bind:this={trigger} onkeydown={triggerKey} onclick={() => open = !open}>
    <svg aria-hidden="true" width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M8 19V5M4 9l4-4 4 4" class:quiet={!oneWay && dir === "desc"} /><path d="M16 5v14M12 15l4 4 4-4" class:quiet={!oneWay && dir === "asc"} /></svg>
    {#if showOrder}<span class="sort-menu-order">{current?.label ?? field}{oneWay && changed && field === defaultField ? ", reversed" : ""}</span>{/if}
  </button>
  {#if !phone}
    <div class="sm-popover" class:floating bind:this={menu} popover={canPopover ? "manual" : undefined} role="dialog" aria-label={label} hidden={!open}
      style:top={floating ? `${menuTop}px` : undefined} style:left={floating ? `${menuLeft}px` : undefined} style:max-height={floating && menuMax ? `${menuMax}px` : undefined}>{@render body()}</div>
  {/if}
</span>
{#if open && phone}<PhoneSheet label={label} title={label} onClose={close} closeLabel="Done" closeX footer={false}>{@render body()}</PhoneSheet>{/if}

<style>
  .sort-menu { position: relative; flex: none; display: inline-flex; }
  .sort-menu-button { position: relative; --btn-height: 44px; height: 44px; }
  .sort-menu-button.with-order { display: inline-flex; align-items: center; width: auto; gap: 6px; padding-inline: 10px; }
  .sort-menu-order { white-space: nowrap; font-size: .8rem; }
  .sort-menu-button.active { color: var(--accent); border-color: var(--accent); }
  .sort-menu-button .quiet { opacity: .3; } /* the other direction: the strong arrow is the one in use */
  .sm-popover[hidden] { display: none; }
  .sm-popover { position: absolute; z-index: 30; top: 100%; right: 0; margin-top: 6px; display: flex; flex-direction: column; gap: 8px; width: min(26rem, calc(100vw - 16px)); box-sizing: border-box; max-height: calc(100dvh - 16px); overflow: auto; padding: 10px; background: var(--panel, #1b1d20); color: var(--text); border: 1px solid var(--border, #383d43); border-radius: var(--preset-corner, 8px); }
  .sm-popover.floating { position: fixed; inset: auto; margin: 0; }
  .sm-dir { display: grid; grid-template-columns: 1fr 1fr; gap: 2px; padding: 2px; border-radius: var(--preset-corner, 8px); background: color-mix(in srgb, var(--muted) 14%, transparent); }
  .sm-dir button { min-height: 34px; border: 0; border-radius: var(--preset-corner, 6px); background: transparent; color: var(--text); font: inherit; }
  .sm-dir button[aria-pressed="true"] { background: var(--accent); color: var(--accent-ink); }
  .sm-dir-hidden { display: none; } /* "Original order" has no direction to pick */
  .sm-groups { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 6px 10px; }
  .sm-group { display: grid; align-content: start; }
  .sm-heading { padding: 4px 8px 2px; font-size: .7rem; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); }
  .sm-row { min-width: 0; gap: 6px; display: flex; align-items: center; justify-content: space-between; min-height: 34px; padding: 0 8px; border: 0; border-radius: var(--preset-corner, 6px); background: transparent; color: var(--text); font: inherit; text-align: left; }
  .sm-row > span:first-child { min-width: 0; overflow-wrap: anywhere; }
  .sm-row[aria-checked="true"] { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .sm-row[aria-disabled="true"], .sm-dir button[aria-disabled="true"] { opacity: .5; }
  :global(.phone-sheet) .sm-groups { grid-template-columns: 1fr; }
  :global(.phone-sheet) .sm-row { min-height: 44px; }
  :global(.phone-sheet) .sm-dir button { min-height: 44px; }
</style>
