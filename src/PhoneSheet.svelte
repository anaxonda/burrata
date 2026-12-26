<script lang="ts">
  /**
   * Phone bottom sheet: a plain list of actions (icon + label rows, 48px), grouped, with an optional second step
   * (`onBack`) shown in the same sheet. Nothing expands inline on the page. Styling: `.phone-actions` in phone-layout.css.
   */
  import type { Snippet } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { keepFromLabel } from "./lib/keep-from-label";
  let { label, title, subtitle = "", onClose, onBack, closeLabel = "Cancel", onClear, closeX = false, footer = true, expandable = false, children }: {
    label: string; title: string; subtitle?: string; onClose: () => void; onBack?: () => void; closeLabel?: string; onClear?: () => void; /** Also show a x in the header (menus). */ closeX?: boolean; /** Hide the bottom Cancel/Clear bar (the sheet then has only the header x). */ footer?: boolean; /** Opens at half height; the handle can be dragged or tapped to grow it. */ expandable?: boolean; children: Snippet;
  } = $props();
  let tall = $state(false);
  let dragFrom = 0;
  function dragStart(event: PointerEvent) { dragFrom = event.clientY; (event.currentTarget as HTMLElement).setPointerCapture?.(event.pointerId); }
  function dragEnd(event: PointerEvent) {
    const delta = event.clientY - dragFrom;
    if (Math.abs(delta) < 8) tall = !tall; else tall = delta < 0;
  }
  // A sheet with the x and the default "Cancel" label needs no second close button; a custom label (e.g. "Done") stays.
  const showClose = $derived(!closeX || closeLabel !== "Cancel");
  // The Back gesture closes the sheet first (one history entry per open sheet).
</script>

<dialog class="phone-actions phone-sheet" aria-label={label} class:expandable class:tall use:modalDialog={{ onCancel: onClose, noAutofocus: true }}
  onclick={event => { keepFromLabel(event.currentTarget, event); if (event.target === event.currentTarget) onClose(); }}>
  {#if expandable}<button type="button" class="sheet-handle" aria-label={tall ? "Show less" : "Show more"} aria-expanded={tall} onpointerdown={dragStart} onpointerup={dragEnd} onkeydown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); tall = !tall; } }}></button>{/if}
  <header class="phone-sheet-title">
    {#if onBack}<button type="button" class="sheet-back" aria-label="Back" onclick={onBack}>←</button>{/if}
    <h2 class:long={title.length > 40}>{title}{#if subtitle}<small>{subtitle}</small>{/if}</h2>
    {#if closeX}<button type="button" class="sheet-close" aria-label="Close" onclick={onClose}>×</button>{/if}
  </header>
  <div class="phone-sheet-list">{@render children()}</div>
  {#if footer && (onClear || showClose)}<div class="phone-sheet-footer">
    {#if onClear}<button type="button" onclick={onClear}>Clear filters</button>{/if}
    {#if showClose}<button type="button" class="sheet-cancel" onclick={onClose}>{closeLabel}</button>{/if}
  </div>{/if}
</dialog>

<style>
  /* Half height only where half is usable; a short (landscape) screen gives the sheet all of it, like any menu. */
  @media (min-height: 481px) {
    .phone-sheet.expandable[open] { height: 50dvh; max-height: 50dvh; transition: height 160ms ease; }
    .phone-sheet.expandable.tall[open] { height: 90dvh; max-height: 90dvh; }
  }
  .sheet-handle { flex: none; align-self: center; width: 100%; height: 24px; margin: 0; padding: 0; background: transparent; border: 0; touch-action: none; position: relative; }
  .sheet-handle::after { content: ""; position: absolute; left: 50%; top: 9px; width: 40px; height: 5px; margin-left: -20px; border-radius: 3px; background: var(--muted); opacity: .6; }
  .phone-sheet-title { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; }
  /* The whole title, on as many lines as it needs: list rows cut it off, and this is where a phone user reads it. */
  /* The font's own line height: scripts with deep strokes (Nastaliq) must not run into the line below. */
  .phone-sheet-title h2 { flex: 1; min-width: 0; margin: 0; overflow-wrap: anywhere; line-height: normal; max-height: 40dvh; overflow: auto; }
  :global(:is(.app-shell, .party-guest).phone .phone-actions) .phone-sheet-title h2.long { font-size: 16px; }
  .phone-sheet-title h2 small { display: block; color: var(--muted); font-size: 13px; font-weight: 400; }
  .phone-sheet-title button { width: 44px; margin: 0; background: transparent; border: 0; font-size: 24px; }
  .phone-sheet[open] { display: flex; flex-direction: column; overflow: hidden; }
  .phone-sheet[open] { padding-bottom: max(12px, var(--sai-bottom)); box-sizing: border-box; }
  .phone-sheet-title, .phone-sheet-footer { flex: none; }
  .phone-sheet-footer { display: flex; gap: 8px; margin-top: 6px; }
  .phone-sheet-footer button { flex: 1 1 0; width: auto; min-height: 44px; margin: 0; }
  .phone-sheet-list { display: grid; grid-template-columns: minmax(0, 1fr); min-height: 0; overflow: auto; overscroll-behavior: contain; }
  :global(.app-shell.light) .phone-sheet-list { --sheet-edge: rgba(0,0,0,.14); }
  /* Short (landscape) screens: the list scrolls inside the sheet, so edge shadows show that there is more above or below. */
  @media (max-height: 480px) {
    .phone-sheet-list { background:
      linear-gradient(var(--surface, #151a17) 30%, transparent) 0 0 / 100% 22px no-repeat local,
      linear-gradient(transparent, var(--surface, #151a17) 70%) 0 100% / 100% 22px no-repeat local,
      radial-gradient(farthest-side at 50% 0, var(--sheet-edge, rgba(0,0,0,.45)), transparent) 0 0 / 100% 9px no-repeat scroll,
      radial-gradient(farthest-side at 50% 100%, var(--sheet-edge, rgba(0,0,0,.45)), transparent) 0 100% / 100% 9px no-repeat scroll; }
    .phone-sheet[open] { padding-top: 8px; }
    .sheet-handle { display: none; }
  }
  .phone-sheet-list :global(.sheet-group) { display: grid; padding: 4px 0; border-top: 1px solid var(--line); }
  .phone-sheet-list :global(.sheet-group:first-child) { border-top: 0; }
  .phone-sheet-list :global(.sheet-row) {
    display: flex; align-items: center; gap: 14px; width: 100%; min-height: 48px; margin: 0; padding: 0 4px; box-sizing: border-box;
    background: transparent; border: 0; border-radius: 10px; box-shadow: none; color: var(--text); font: inherit; text-align: left; text-decoration: none;
  }
  /* A label takes the lines it needs (pages may keep their own buttons on one line). */
  .phone-sheet-list :global(.sheet-row > span:not(.sheet-chevron)) { min-width: 0; white-space: normal; overflow-wrap: anywhere; }
  .phone-sheet-list :global(.sheet-row:active) { background: color-mix(in srgb, var(--text) 10%, transparent); }
  .phone-sheet-list :global(.sheet-row:disabled) { opacity: .5; }
  /* One fixed 28px icon column for every row (outline icons, the filled heart and artwork alike). */
  .phone-sheet-list :global(.sheet-row > svg) { flex: none; box-sizing: content-box; width: 20px; height: 20px; padding-inline: 4px; color: var(--muted); }
  .phone-sheet-list :global(.sheet-row > .entry-image) { flex: none; box-sizing: border-box; width: 28px; height: 28px; }
  .phone-sheet-list :global(.sheet-row > svg.filled) { color: color-mix(in srgb, var(--danger) 60%, #f1768d); }
  .phone-sheet-list :global(.sheet-row > .sheet-chevron) { margin-inline-start: auto; color: var(--muted); }
  .phone-sheet-list :global(label.sheet-row) { justify-content: space-between; }
  .phone-sheet-list :global(.sheet-note) { margin: 0; padding: 4px; color: var(--muted); font-size: 13px; }
</style>
