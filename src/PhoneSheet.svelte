<script lang="ts">
  /**
   * Phone bottom sheet: a plain list of actions (icon + label rows, 48px), grouped, with an optional second step
   * (`onBack`) shown in the same sheet. Nothing expands inline on the page. Styling: `.phone-actions` in phone-layout.css.
   */
  import type { Snippet } from "svelte";
  import { modalDialog, overPage } from "./lib/modal-dialog";
  import { keepFromLabel } from "./lib/keep-from-label";
  import { EASING, MOTION_MS, prefersReducedMotion } from "./lib/phone-motion";
  let { label, title, subtitle = "", onClose, onBack, closeLabel = "Cancel", onClear, clearLabel = "Clear filters", closeX = false, footer = true, expandable = false, page = false, badge, children }: {
    label: string; title: string; subtitle?: string; onClose: () => void; onBack?: () => void; closeLabel?: string; onClear?: () => void; clearLabel?: string; /** Also show a x in the header (menus). */ closeX?: boolean; /** Hide the bottom Cancel/Clear bar (the sheet then has only the header x). */ footer?: boolean; /** Opens at half height; the handle can be dragged or tapped to grow it. */ expandable?: boolean; /** The page behind stays in reach, as while text is selected in it. Fixed when it opens. */ page?: boolean; /** Beside the title. */ badge?: Snippet; children: Snippet;
  } = $props();
  const open = (node: HTMLDialogElement) => page ? overPage(node, onClose) : modalDialog(node, { onCancel: onClose, noAutofocus: true });
  let tall = $state(false);
  /** On a short screen the sheet has one height only: the handle is just for pulling it down there. */
  let screenHeight = $state(0);
  const growable = $derived(expandable && screenHeight > 480);
  /** How far a finger has pulled the sheet down; it follows and closes past a point, like any phone sheet. */
  let pull = $state(0);
  let pulling = $state(false);
  let dragFrom = 0, dragPointer = -1;
  const CLOSE_AFTER = 64, TAP_SLOP = 8;
  let sheet: HTMLDialogElement;
  let leaving = false;
  /** Slide down from where the sheet is, then close. */
  function leave(from = 0) {
    if (leaving) return;
    if (prefersReducedMotion() || typeof sheet.animate !== "function") { onClose(); return; }
    leaving = true;
    const animation = sheet.animate([{ translate: `0 ${from}px` }, { translate: "0 100%" }], { duration: MOTION_MS, easing: EASING, fill: "forwards" });
    const done = () => { if (leaving) { leaving = false; onClose(); } };
    animation.onfinish = done; animation.oncancel = done;
  }
  function dragStart(event: PointerEvent) {
    const area = event.currentTarget as HTMLElement;
    // The title row is a second place to pull at, for a finger only; its buttons stay buttons.
    const onHandle = area.classList.contains("sheet-handle");
    if (dragPointer !== -1 || !onHandle && (event.pointerType !== "touch" || (event.target as Element).closest("button, select"))) return;
    dragPointer = event.pointerId; dragFrom = event.clientY; pulling = true;
    area.setPointerCapture?.(event.pointerId);
  }
  function dragMove(event: PointerEvent) { if (event.pointerId === dragPointer) pull = Math.max(0, event.clientY - dragFrom); }
  function dragCancel(event: PointerEvent) { if (event.pointerId === dragPointer) { dragPointer = -1; pull = 0; pulling = false; } }
  function dragEnd(event: PointerEvent) {
    if (event.pointerId !== dragPointer) return;
    const delta = event.clientY - dragFrom, area = event.currentTarget as HTMLElement;
    const height = area.closest("dialog")?.clientHeight ?? 0;
    dragCancel(event);
    if (Math.abs(delta) < TAP_SLOP) { if (growable && area.classList.contains("sheet-handle")) tall = !tall; }
    else if (delta < 0) { if (growable) tall = true; }
    else if (growable && tall && delta < height / 2) tall = false; // first back to half, a long pull closes at once
    else if (delta >= CLOSE_AFTER) leave(delta);
  }
  // A sheet with the x and the default "Cancel" label needs no second close button; a custom label (e.g. "Done") stays.
  const showClose = $derived(!closeX || closeLabel !== "Cancel");
  // The Back gesture closes the sheet first (one history entry per open sheet).
</script>

<svelte:window bind:innerHeight={screenHeight} />
<dialog bind:this={sheet} class="phone-actions phone-sheet" aria-label={label} class:expandable class:tall class:pulling style:translate={pull ? `0 ${pull}px` : undefined} use:open
  onclick={event => { keepFromLabel(event.currentTarget, event); if (event.target === event.currentTarget) leave(); }}>
  {#if expandable}<button type="button" class="sheet-handle" aria-label={tall ? "Show less" : "Show more"} aria-expanded={tall} aria-hidden={!growable} tabindex={growable ? undefined : -1} onpointerdown={dragStart} onpointermove={dragMove} onpointerup={dragEnd} onpointercancel={dragCancel} onkeydown={event => { if (growable && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); tall = !tall; } }}></button>{/if}
  <!-- svelte-ignore a11y_no_static_element_interactions -- pulling is an extra; the buttons, Escape and Back close the sheet too -->
  <header class="phone-sheet-title" onpointerdown={dragStart} onpointermove={dragMove} onpointerup={dragEnd} onpointercancel={dragCancel}>
    {#if onBack}<button type="button" class="sheet-back" aria-label="Back" onclick={onBack}>←</button>{/if}
    <h2 class:long={title.length > 40}>{title}{#if subtitle}<small>{subtitle}</small>{/if}</h2>
    {#if badge}{@render badge()}{/if}
    {#if closeX}<button type="button" class="sheet-close" aria-label="Close" onclick={() => leave()}>×</button>{/if}
  </header>
  <div class="phone-sheet-list">{@render children()}</div>
  {#if footer && (onClear || showClose)}<div class="phone-sheet-footer">
    {#if onClear}<button type="button" onclick={onClear}>{clearLabel}</button>{/if}
    {#if showClose}<button type="button" class="sheet-cancel" onclick={() => leave()}>{closeLabel}</button>{/if}
  </div>{/if}
</dialog>

<style>
  /* Half height only where half is usable; a short (landscape) screen gives the sheet all of it, like any menu. */
  @media (min-height: 481px) {
    .phone-sheet.expandable[open] { height: 50dvh; max-height: 50dvh; }
    .phone-sheet.expandable[open]:not(.pulling) { transition: height 160ms ease, translate 160ms ease; }
    .phone-sheet.expandable.tall[open] { height: 90dvh; max-height: 90dvh; }
  }
  .sheet-handle { flex: none; align-self: center; width: 100%; height: 24px; margin: 0; padding: 0; background: transparent; border: 0; touch-action: none; position: relative; }
  .sheet-handle::after { content: ""; position: absolute; left: 50%; top: 9px; width: 40px; height: 5px; margin-left: -20px; border-radius: 3px; background: var(--muted); opacity: .6; }
  .phone-sheet:not(.pulling) { transition: translate 160ms ease; }
  @media (prefers-reduced-motion: reduce) { .phone-sheet:not(.pulling) { transition: none !important; } }
  /* Over a page that stays in reach nothing is dimmed. */
  .phone-sheet.phone-actions:popover-open::backdrop { background: none; backdrop-filter: none; }
  .phone-sheet-title { touch-action: none; }
  /* The title is its own scroll box, so it does not take over the header's rule. */
  .phone-sheet-title h2 { touch-action: none; }
  .phone-sheet-title h2.long { touch-action: pan-y; }
  .phone-sheet-title { display: flex; align-items: center; gap: 8px; margin-bottom: 4px; }
  /* The whole title, on as many lines as it needs: list rows cut it off, and this is where a phone user reads it. */
  /* The font's own line height: scripts with deep strokes (Nastaliq) must not run into the line below. */
  .phone-sheet-title h2 { flex: 1; min-width: 0; margin: 0; overflow-wrap: anywhere; line-height: normal; max-height: 40dvh; overflow: auto; }
  :global(.app-shell.phone .phone-actions) .phone-sheet-title h2.long { font-size: 16px; }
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
    .sheet-handle { height: 16px; }
    .sheet-handle::after { top: 3px; }
  }
  .phone-sheet-list :global(.sheet-group) { display: grid; padding: 4px 0; border-top: 1px solid var(--line); }
  .phone-sheet-list :global(.sheet-group:first-child) { border-top: 0; }
  .phone-sheet-list :global(.sheet-row) {
    display: flex; align-items: center; gap: 14px; width: 100%; min-height: 48px; margin: 0; padding: 0 4px; box-sizing: border-box;
    background: transparent; border: 0; border-radius: var(--preset-corner, 10px); box-shadow: none; color: var(--text); font: inherit; text-align: left; text-decoration: none;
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
