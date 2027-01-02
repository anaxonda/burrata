<script lang="ts">
  // The one row for every list outside TrackList (playlists, stations, history, downloads, queue, bookmarks, works,
  // folders, remote results, search history). Same structure and sizes on phone and desktop: leading art or icon,
  // title, one muted subtitle, trailing controls. Long press (touch) and right click open the same menu as the ⋯ button.
  import type { Snippet } from "svelte";
  import { touchGestures } from "./lib/touch-gestures";

  export interface RowMenuPoint { x: number; y: number; rect: DOMRect | null }
  let { title, subtitle = "", subtitleEnd, meta = "", round = false, active = false, selected = false, offline = "", device = "", art, icon = "", leading, below, trailing, onclick, oncontextmenu, onmenu, menuLabel = "", label, as = "div", kind, class: className = "" }: {
    title: string;
    /** One secondary line, ellipsised. */
    subtitle?: string;
    subtitleEnd?: Snippet;
    /** Short muted text at the trailing edge (a count, a time). */
    meta?: string;
    /** Round artwork (artists); square otherwise. */
    round?: boolean;
    /** Now playing / current item. */
    active?: boolean;
    /** Picked in a selection. */
    selected?: boolean;
    /** Tooltip/label for the tiny available-offline icon; the icon renders only when set. */
    offline?: string;
    /** Name of the device that holds the item; the "on <device>" icon renders only when the item has a `device` field. */
    device?: string;
    art?: Snippet;
    /** A glyph shown in the art slot when there is no `art`. */
    icon?: string;
    /** Control before the art (a checkbox). */
    leading?: Snippet;
    /** Content under the subtitle (a progress bar). */
    below?: Snippet;
    /** Extra trailing control (a heart); rendered outside the main button, before ⋯. */
    trailing?: Snippet;
    /** Without `onclick` the main area is plain content, not a button. */
    onclick?: (event: MouseEvent) => void;
    oncontextmenu?: (event: MouseEvent) => void;
    /** Opens the row menu: from ⋯, right click and long press. When set (with `menuLabel`) the row draws the ⋯ button itself. */
    onmenu?: (point: RowMenuPoint) => void;
    menuLabel?: string;
    label?: string;
    as?: "div" | "li";
    /** What the row stands for (lib/print-theme.ts PageKind): colours its tile. */
    kind?: string;
    class?: string;
  } = $props();

  function contextMenu(event: MouseEvent) {
    if (oncontextmenu) { oncontextmenu(event); return; }
    if (!onmenu) return;
    event.preventDefault();
    if ((event as unknown as PointerEvent).pointerType === "touch") return;
    onmenu({ x: event.clientX, y: event.clientY, rect: null });
  }
  const gestures = $derived(onmenu ? { onLongPress: (point: { x: number; y: number; rect: DOMRect }) => onmenu({ x: point.x, y: point.y, rect: point.rect }) } : {});
</script>

{#snippet inner()}
  <span class="phone-row-art" class:round aria-hidden="true">{#if art}{@render art()}{:else if icon}<span class="phone-row-glyph">{icon}</span>{/if}</span>
  <span class="phone-row-copy">
    <strong class="phone-row-title bidi bidi-line" dir="auto">{title}</strong>
    <span class="phone-row-sub">
      {#if offline}<span class="phone-row-icon" role="img" aria-label={offline} title={offline}>⇩</span>{/if}
      {#if device}<span class="phone-row-icon" role="img" aria-label={`On ${device}`} title={`On ${device}`}>▯</span>{/if}
      {#if subtitle}<!-- One name takes its own direction; several stay in order, each isolated (a right-to-left artist must not flip the line). -->{@const parts = subtitle.split(" · ")}<span class="phone-row-subtext bidi bidi-line" dir={parts.length === 1 ? "auto" : "ltr"}>{#if parts.length === 1}{subtitle}{:else}{#each parts as part, at}{at ? " · " : ""}<bdi>{part}</bdi>{/each}{/if}</span>{/if}
      {@render subtitleEnd?.()}
    </span>
    {@render below?.()}
  </span>
  {#if meta}<span class="phone-row-meta">{meta}</span>{/if}
{/snippet}

<svelte:element this={as} data-kind={kind} class={`phone-row list-row ${className}`} class:active class:selected oncontextmenu={contextMenu} use:touchGestures={gestures}>
  {@render leading?.()}
  {#if onclick}
    <button type="button" class="phone-row-main" aria-label={label} aria-current={active ? "true" : undefined} {onclick}>{@render inner()}</button>
  {:else}
    <div class="phone-row-main static" aria-current={active ? "true" : undefined}>{@render inner()}</div>
  {/if}
  {@render trailing?.()}
  {#if onmenu && menuLabel}
    <button type="button" class="phone-row-menu" aria-label={menuLabel} aria-haspopup="dialog" title="More actions" onclick={event => { const rect = event.currentTarget.getBoundingClientRect(); onmenu({ x: rect.right, y: rect.bottom, rect }); }}>⋯</button>
  {/if}
</svelte:element>

<style>
  .phone-row { position: relative; display: flex; align-items: center; gap: 4px; min-width: 0; min-height: 60px; box-sizing: border-box; padding: 6px 0; list-style: none; }
  .phone-row::after { content: ""; position: absolute; left: 60px; right: 0; bottom: 0; height: 1px; background: color-mix(in srgb, var(--line, #454a50) 45%, transparent); }
  /* A long press opens the row menu (or does nothing); it never starts a text selection. */
  @media (pointer: coarse) { .phone-row { -webkit-user-select: none; user-select: none; -webkit-touch-callout: none; } }
  .phone-row:hover { background: color-mix(in srgb, var(--text, #fff) 5%, transparent); }
  .phone-row-main { all: unset; box-sizing: border-box; display: flex; align-items: center; gap: 12px; flex: 1 1 0; min-width: 0; min-height: 48px; }
  button.phone-row-main { cursor: pointer; }
  .phone-row-main:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  /* One highlight for "current": the title turns accent and the row gets the same soft wash as a playing track row. */
  .phone-row.active { background: color-mix(in srgb, var(--accent) 12%, transparent); }
  .phone-row.active .phone-row-title { color: var(--accent); }
  .phone-row.selected { outline: 2px solid color-mix(in srgb, var(--accent) 70%, transparent); outline-offset: -2px; }
  .phone-row-art { display: grid; flex: none; width: 48px; height: 48px; overflow: hidden; border-radius: var(--preset-corner, 6px); background: var(--raised, #22262b); place-items: center; }
  .phone-row-art:empty { background: none; }
  .phone-row-art.round { border-radius: var(--cover-round, 50%); }
  .phone-row-art :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .phone-row-glyph { font-size: 20px; color: var(--muted); }
  .phone-row-copy { display: grid; gap: 1px; flex: 1 1 0; min-width: 0; }
  .phone-row-title, .phone-row-subtext { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .phone-row-title { font-size: 15px; font-weight: 600; }
  .phone-row-sub { display: flex; align-items: center; gap: 5px; min-width: 0; font-size: 13px; color: var(--muted); }
  .phone-row-subtext { flex: 0 1 auto; }
  .phone-row-icon { flex: none; font-size: 11px; color: var(--accent); }
  .phone-row-meta { flex: none; font-size: 12px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .phone-row :global(.phone-row-menu), .phone-row-menu { flex: none; width: 44px; height: 44px; padding: 0; border: 0; background: transparent; color: var(--muted); font-size: 20px; }
</style>
