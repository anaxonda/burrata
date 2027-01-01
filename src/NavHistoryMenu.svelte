<script lang="ts">
  /**
   * The list of previous or next pages opened from Back / Forward (right-click, long press, Shift+F10): a popover on
   * wide layouts, the shared bottom sheet on phones. Choosing an entry jumps there.
   */
  import NavIcon from "./NavIcon.svelte";
  import PhoneSheet from "./PhoneSheet.svelte";
  import { escapeLayer } from "./lib/dismiss";
  import { isPhone } from "./lib/phone.svelte";
  import type { HistoryEntry, RouteKind } from "./lib/route-history";
  let { title, entries, anchor, onPick, onClose }: {
    title: string;
    entries: HistoryEntry[];
    anchor: { x: number; y: number };
    onPick: (n: number) => void;
    onClose: () => void;
  } = $props();
  const phone = $derived(isPhone());
  const iconFor: Record<RouteKind, string> = { artist: "artists", album: "albums", playlist: "playlists", search: "search", library: "library", radio: "radio", history: "history", downloads: "downloaded", folders: "folders", settings: "settings", other: "more" };
  let panel = $state<HTMLDivElement>();
  const left = $derived(Math.max(8, Math.min(anchor.x, (typeof window === "undefined" ? 1200 : window.innerWidth) - 280)));
  const top = $derived(Math.max(8, Math.min(anchor.y, (typeof window === "undefined" ? 800 : window.innerHeight) - 340)));
  $effect(() => phone ? undefined : escapeLayer(() => panel, () => onClose()));
  $effect(() => { if (!phone) panel?.querySelector<HTMLButtonElement>("button:not([disabled])")?.focus(); });
</script>

<svelte:window onpointerdown={event => { if (!phone && panel && event.target instanceof Node && !panel.contains(event.target)) onClose(); }} />

{#snippet rows()}
  {#each entries as entry (entry.n)}
    <button type="button" class="sheet-row nav-history-row" class:current={entry.current} disabled={entry.current} aria-current={entry.current ? "page" : undefined}
      onclick={() => onPick(entry.n)}>
      <NavIcon id={iconFor[entry.kind]} size={18} /><span class="nav-history-title">{entry.title}</span>{#if entry.current}<small>Current</small>{/if}
    </button>
  {/each}
{/snippet}

{#if phone}
  <PhoneSheet label={title} {title} onClose={onClose} closeLabel="Close"><div class="sheet-group">{@render rows()}</div></PhoneSheet>
{:else}
  <div class="nav-history-menu" role="menu" aria-label={title} bind:this={panel} style:left={`${left}px`} style:top={`${top}px`}>
    <strong>{title}</strong>
    {@render rows()}
  </div>
{/if}

<style>
  .nav-history-menu { position: fixed; z-index: 80; width: 264px; max-height: 332px; overflow: auto; display: grid; gap: 2px; padding: 6px; box-sizing: border-box; background: var(--surface); color: var(--text); border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); box-shadow: 0 8px 24px #0006; }
  .nav-history-menu strong { padding: 4px 8px; font-size: 11px; color: var(--muted); }
  .nav-history-row { display: flex; align-items: center; gap: 10px; width: 100%; min-height: 32px; padding: 0 8px; background: transparent; border-color: transparent; text-align: left; }
  .nav-history-row.current { opacity: 1; color: var(--accent); }
  .nav-history-title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nav-history-row small { color: var(--muted); }
</style>
