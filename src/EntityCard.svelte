<script lang="ts">
  // The one card for artists, composers, playlists, radio stations and search results. Grid layout is the quiet card
  // (cover or avatar, two-line title, one-line subtitle, one muted meta line, no button row; hover and focus show ▶︎ and
  // ⋯ on the cover). List layout is the shared ListRow. Click or tap opens, right click or long press opens the menu.
  // "Detailed cards" (gridCardPrefs) swaps the muted line for the verbose `detail` text.
  import type { Snippet } from "svelte";
  import ListRow, { type RowMenuPoint } from "./ListRow.svelte";
  import { gridCardPrefs } from "./lib/grid-card-prefs.svelte";
  import { touchGestures } from "./lib/touch-gestures";

  let { title, subtitle = "", meta = "", detail = "", icon = "", art, layout = "grid", round = false, kind = round ? "artists" : "albums", active = false, sourceBadge = "", label, menuLabel = "", playLabel = "",
    onOpen, onPlay, onmenu, extra, class: className = "" }: {
    title: string;
    /** One line under the title (artist, country). */
    subtitle?: string;
    /** The one muted line of the quiet card (a count, a year). */
    meta?: string;
    /** Verbose line shown instead of `meta` when "Detailed cards" is on, and as the list row's subtitle tail. */
    detail?: string;
    /** Glyph or initials when there is no `art`. */
    icon?: string;
    art?: Snippet;
    layout?: "grid" | "list";
    round?: boolean;
    /** What the card stands for: colours an empty cover. */
    kind?: string;
    active?: boolean;
    /** Small label on the cover, only for items that are not in the user's own library. */
    sourceBadge?: string;
    label?: string;
    menuLabel?: string;
    /** Accessible name of the cover ▶︎ button; ▶︎ is drawn only when `onPlay` is set. */
    playLabel?: string;
    onOpen: () => void;
    onPlay?: () => void;
    onmenu?: (point: RowMenuPoint) => void;
    /** Content under the card (for example a profile chooser). */
    extra?: Snippet;
    class?: string;
  } = $props();
  const shownMeta = $derived(gridCardPrefs.detailed && detail ? detail : meta);
  let moreButton = $state<HTMLButtonElement>();
  function openMenu(event: Event) {
    if (!onmenu) return;
    event.preventDefault();
    if (event.type === "contextmenu") { const pointer = event as MouseEvent; if ((event as PointerEvent).pointerType === "touch") return; onmenu({ x: pointer.clientX, y: pointer.clientY, rect: null }); return; }
    const box = moreButton?.getBoundingClientRect() ?? (event.currentTarget as HTMLElement | null)?.getBoundingClientRect() ?? null;
    onmenu({ x: box?.right ?? 0, y: box?.bottom ?? 0, rect: box });
  }
  function shortcut(event: KeyboardEvent) { if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) openMenu(event); }
</script>

{#if layout === "list"}
  <div class={`entity-card ec-list ${className}`} data-kind={kind}>
  <ListRow class="ec-row" {title} subtitle={[subtitle, gridCardPrefs.detailed && detail ? detail : meta].filter(Boolean).join(" · ")} {round} {active} {icon} {art} {label}
    onclick={onOpen} {onmenu} {menuLabel} />
  {@render extra?.()}
  </div>
{:else}
  <article class={`entity-card ec-grid ${className}`} data-kind={kind} class:active use:touchGestures={onmenu ? { onLongPress: point => onmenu({ x: point.x, y: point.y, rect: point.rect }) } : {}} oncontextmenu={openMenu}>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="ec-cover" onclick={event => { if (!(event.target as Element).closest("button")) onOpen(); }}>
      <div class="ec-art" class:round aria-hidden="true">{#if art}{@render art()}{:else}<span class="ec-icon">{icon}</span>{/if}</div>
      {#if sourceBadge}<span class="ec-badge">{sourceBadge}</span>{/if}
      {#if onPlay}<button class="ec-play" type="button" aria-label={playLabel || `Play ${title}`} title={playLabel || `Play ${title}`} onclick={onPlay} onkeydown={shortcut}><svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true"><path d="M8 5.5v13l11-6.5z" fill="currentColor" /></svg></button>{/if}
      {#if onmenu}<button class="ec-more" type="button" bind:this={moreButton} aria-haspopup="dialog" aria-label={menuLabel || `More actions for ${title}`} title="More actions" onclick={openMenu} onkeydown={shortcut}>⋯</button>{/if}
    </div>
    <div class="ec-copy">
      <button class="ec-title" type="button" aria-label={label} aria-current={active ? "true" : undefined} onclick={onOpen} onkeydown={shortcut}><strong class="bidi" dir="auto" title={title}>{title}</strong></button>
      {#if subtitle}<span class="ec-sub bidi" dir="auto">{subtitle}</span>{/if}
      {#if shownMeta}<small class="ec-meta">{shownMeta}</small>{/if}
    </div>
    {@render extra?.()}
  </article>
{/if}

<style>
  .ec-grid { display: grid; gap: .45rem; align-content: start; min-width: 0; max-width: 100%; padding: 0; border: 1px solid transparent; background: transparent; box-sizing: border-box; }
  .ec-cover { position: relative; min-width: 0; cursor: pointer; }
  .ec-art { display: grid; place-items: center; width: 100%; aspect-ratio: 1; overflow: hidden; border-radius: var(--preset-corner, 6px); background: color-mix(in srgb, var(--accent) 14%, var(--raised)); box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--text) 10%, transparent); }
  .ec-art.round { border-radius: var(--cover-round, 50%); }
  .ec-art :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .ec-icon { font-size: 2rem; font-weight: 700; color: var(--accent); }
  .ec-badge { position: absolute; left: 6px; top: 6px; max-width: calc(100% - 12px); padding: 1px 6px; overflow: hidden; border-radius: var(--preset-corner, 999px); background: color-mix(in srgb, var(--base) 78%, transparent); color: var(--text); font-size: .68rem; text-overflow: ellipsis; white-space: nowrap; }
  .ec-play, .ec-more { position: absolute; opacity: 0; transition: opacity 120ms ease; }
  .ec-play { right: 8px; bottom: 8px; display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border: 0; border-radius: 50%; background: var(--accent); color: var(--accent-ink); }
  .ec-more { right: 6px; top: 6px; min-width: 32px; min-height: 32px; padding: 0 6px; background: color-mix(in srgb, var(--base) 78%, transparent); }
  .ec-grid:hover :is(.ec-play, .ec-more), .ec-grid:focus-within :is(.ec-play, .ec-more), :is(.ec-play, .ec-more):focus-visible { opacity: 1; }
  @media (hover: none) { .ec-play { display: none; } .ec-more { opacity: 0; pointer-events: none; } .ec-grid:focus-within .ec-more { pointer-events: auto; } }
  .ec-copy { display: grid; gap: .15rem; min-width: 0; }
  .ec-title { width: fit-content; max-width: 100%; min-width: 0; padding: 0; border: 0; background: transparent; color: inherit; text-align: left; white-space: normal; overflow-wrap: anywhere; min-height: 0; }
  .ec-title > strong { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .ec-title:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .ec-grid.active .ec-title { color: var(--accent); }
  .ec-sub, .ec-meta { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); }
  .ec-sub { font-size: .82rem; }
  .ec-meta { font-size: .78rem; }
</style>
