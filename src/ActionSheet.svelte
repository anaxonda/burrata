<script lang="ts">
  /**
   * The one menu component. Entries come grouped from buildActionGroups() (lib/track-actions.ts). Desktop: popover
   * anchored to the trigger or pointer (ActionMenu). Phone: bottom sheet (PhoneSheet) with 48 px rows. One dismiss
   * path for both: Escape, tap outside, the x button and the Back gesture (each parent registers a back layer).
   */
  import type { Snippet } from "svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import HeartIcon from "./HeartIcon.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import type { ActionEntry, ActionGroup } from "./lib/track-actions";
  import type { MenuAnchorRect } from "./lib/menu-geometry";

  let { label, title, subtitle, groups, anchor = null, anchorRect = null, anchorAlign = "end", playerHeight = 90, class: className = "", closeLabel = "Close actions", onClose, badge, extra, closeAfterRun = true, dismissOnScroll = true, forcePhone }: {
    label: string; title?: string; subtitle?: string; groups: readonly ActionGroup[];
    anchor?: { x: number; y: number } | null; anchorRect?: MenuAnchorRect | null; anchorAlign?: "start" | "end"; playerHeight?: number;
    class?: string; closeLabel?: string; onClose: () => void;
    /** Desktop popover only: badge shown under the title. */
    badge?: Snippet;
    /** Extra rows (sub-lists, custom controls) rendered after the groups in either layout. */
    extra?: Snippet;
    closeAfterRun?: boolean;
    dismissOnScroll?: boolean;
    /** Explicit layout: true = bottom sheet, false = popover; default follows the phone breakpoint. */
    forcePhone?: boolean;
  } = $props();
  const phone = $derived(forcePhone ?? isPhone());
  let confirming = $state<ActionEntry | null>(null);
  function activate(entry: ActionEntry) {
    if (entry.disabled) return;
    if (entry.confirm) { confirming = entry; return; }
    run(entry);
  }
  function run(entry: ActionEntry) {
    confirming = null;
    void entry.run();
    if (closeAfterRun && !entry.keepOpen) onClose();
  }
</script>

{#snippet entryContent(entry: ActionEntry)}
  {#if entry.image}<img class="entry-image" src={entry.image} width="28" height="28" alt="" />{:else if entry.icon === "heart"}<HeartIcon filled={Boolean(entry.filled)} />{:else}<MenuIcon name={entry.icon} />{/if}<span>{entry.label}{#if entry.detail}<small class="entry-detail">{entry.detail}</small>{/if}</span>
{/snippet}

{#if phone}
  <PhoneSheet {label} title={confirming ? confirming.label : title ?? label} subtitle={confirming ? title : subtitle} closeX {onClose} onBack={confirming ? () => confirming = null : undefined}>
    {#if confirming}
      <div class="sheet-group"><p class="sheet-note">{confirming.confirm}</p>
        <button type="button" class="sheet-row danger confirm-action" onclick={() => run(confirming!)}><MenuIcon name="trash" /><span>{confirming.label}</span></button>
        <button type="button" class="sheet-row" onclick={() => confirming = null}><MenuIcon name="close" /><span>Keep</span></button>
      </div>
    {:else}
      {#each groups as group (group.id)}
        <div class="sheet-group" role="group" aria-label={group.title}>
          {#each group.entries as entry (entry.id)}
            <button type="button" class={["sheet-row", entry.className]} class:danger={entry.destructive} data-action={entry.id} aria-pressed={entry.pressed} disabled={entry.disabled} title={entry.reason} aria-label={entry.disabled && entry.reason ? `${entry.label}. ${entry.reason}` : entry.ariaLabel} onclick={() => activate(entry)}>{@render entryContent(entry)}</button>
            {#if entry.disabled && entry.reason}<p class="sheet-note">{entry.reason}</p>{/if}
          {/each}
        </div>
      {/each}
      {@render extra?.()}
    {/if}
  </PhoneSheet>
{:else}
  <ActionMenu {dismissOnScroll} class={className} {label} {title} {subtitle} {closeLabel} {anchor} {anchorRect} {anchorAlign} {playerHeight} {onClose} {badge}>
    {#if confirming}
      <p class="confirm-note">{confirming.confirm}</p>
      <button type="button" class="destructive confirm-action" onclick={() => run(confirming!)}><MenuIcon name="trash" /><span>{confirming.label}</span></button>
      <button type="button" onclick={() => confirming = null}><MenuIcon name="close" /><span>Keep</span></button>
    {:else}
      {#each groups as group, groupIndex (group.id)}
        {#each group.entries as entry, entryIndex (entry.id)}
          <button type="button" class={entry.className} class:menu-section={groupIndex > 0 && entryIndex === 0} class:primary-action={entry.primary} class:destructive={entry.destructive} data-action={entry.id} aria-pressed={entry.pressed} disabled={entry.disabled} title={entry.reason} aria-label={entry.disabled && entry.reason ? `${entry.label}. ${entry.reason}` : entry.ariaLabel} onclick={() => activate(entry)}>{@render entryContent(entry)}</button>
        {/each}
      {/each}
      {@render extra?.()}
    {/if}
  </ActionMenu>
{/if}

<style>
  .entry-image { flex: none; border-radius: 50%; object-fit: cover; }
  .entry-detail { display: block; color: var(--muted); font-size: 11px; }
  .confirm-note { margin: 4px 8px 6px; font-size: 13px; color: var(--muted); }
  :global(.phone-sheet .sheet-row.danger) { color: var(--danger, #e79a93); }
</style>
