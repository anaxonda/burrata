<script lang="ts">
  import { restoreFocusTo } from "./lib/restore-focus";
  import { pushLayer } from "./lib/back-stack";
  import { escapeLayer } from "./lib/dismiss";
  import { closeWhenHidden, openModal, openOverPage } from "./lib/modal-stack";
  import { keepFromLabel } from "./lib/keep-from-label";
  import { onMount, untrack, type Snippet } from "svelte";
  import { positionContextMenu, type MenuAnchorRect } from "./lib/menu-geometry";

  let { label, title, subtitle, closeLabel = "Close actions", anchor = null, anchorRect = null, anchorAlign = "end", playerHeight = 90, role = "dialog", class: className = "", children, badge, page = false, dismissOnScroll = true, onClose }: {
    label: string; title?: string; subtitle?: string; closeLabel?: string;
    anchor?: { x: number; y: number } | null; anchorRect?: MenuAnchorRect | null; playerHeight?: number;
    anchorAlign?: "start" | "end";
    dismissOnScroll?: boolean;
    role?: "dialog" | "menu"; class?: string; children: Snippet; badge?: Snippet; /** The page behind stays in reach, as while text is selected in it. Fixed when it opens. */ page?: boolean; onClose: () => void;
  } = $props();
  let dialog: HTMLDialogElement;
  // A menu opened by keyboard comes with the point 0,0: it opens at the button that was pressed instead.
  const opener = typeof document !== "undefined" && document.activeElement !== document.body ? document.activeElement : null;
  const openerRect = untrack(() => anchor && !anchor.x && !anchor.y ? opener?.getBoundingClientRect() ?? null : null);
  let viewportWidth = $state(1024), viewportHeight = $state(768);
  let menuWidth = $state(320), menuHeight = $state(240);
  const anchored = $derived(Boolean(anchor || anchorRect));
  const position = $derived.by(() => {
    const width = Math.min(menuWidth || 320, Math.max(0, viewportWidth - 16));
    const height = menuHeight || 240;
    const rect = anchorRect ?? openerRect;
    if (rect) return positionContextMenu(rect, { width, height }, { width: viewportWidth, height: viewportHeight }, playerHeight, 8, anchorAlign);
    const bottom = Math.max(8, viewportHeight - Math.max(0, playerHeight) - 8);
    return { left: Math.max(8, Math.min(anchor?.x ?? 8, viewportWidth - width - 8)), top: Math.max(8, Math.min(anchor?.y ?? 8, bottom - height)), maxHeight: Math.max(0, bottom - 8) };
  });
  function isConcealed(element: HTMLElement) {
    if (element.closest("[hidden], [aria-hidden='true'], [inert]")) return true;
    for (let ancestor = element.parentElement; ancestor && ancestor !== dialog; ancestor = ancestor.parentElement) {
      if (ancestor.matches("details:not([open])") &&
          !ancestor.querySelector(":scope > summary:first-of-type")?.contains(element)) return true;
    }
    return false;
  }
  function focusable() {
    return [...dialog.querySelectorAll<HTMLElement>("button:not(:disabled), a[href], input:not(:disabled), select:not(:disabled), textarea:not(:disabled), details > summary:first-of-type, [tabindex]:not([tabindex='-1'])")]
      .filter((element) => {
        const nativeDisclosure = element.matches("details > summary:first-of-type:not([tabindex])");
        return !element.matches(":disabled") && (element.tabIndex >= 0 || nativeDisclosure)
          && !isConcealed(element) && element.getClientRects().length > 0;
      });
  }
  function handleKeydown(event: KeyboardEvent) {
    // Escape goes on to the shared handler: a menu opened inside this one closes first.
    if (event.key === "Escape") return;
    if (event.key === "Tab") {
      const items = focusable(), first = items[0], last = items[items.length - 1];
      if (event.shiftKey && document.activeElement === first && last) { event.preventDefault(); last.focus(); }
      else if (!event.shiftKey && document.activeElement === last && first) { event.preventDefault(); first.focus(); }
    } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      // Editing and adjusting controls keep their own arrows/Home/End: text fields, sliders, selects.
      const target = event.target as HTMLElement | null;
      if (target?.closest("textarea, select, [contenteditable='true'], input:not([type='button'], [type='checkbox'], [type='radio'], [type='submit'])")) return;
      const items = focusable().filter((element) => !element.closest("header"));
      if (items.length) {
        const current = items.indexOf(document.activeElement as HTMLElement);
        const index = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1 : event.key === "ArrowDown" ? (current + 1) % items.length : (current <= 0 ? items.length - 1 : current - 1);
        event.preventDefault(); items[index].focus();
      }
    }
    event.stopPropagation();
  }
  $effect(() => pushLayer(() => onClose()));
  $effect(() => escapeLayer(() => dialog, () => onClose()));
  onMount(() => {
    const trigger = document.activeElement as HTMLElement | null;
    let restoreFocus = true;
    const dismissForLayout = () => { restoreFocus = false; onClose(); };
    const dismissForScroll = (event: Event) => { if (dismissOnScroll && (!(event.target instanceof Node) || !dialog.contains(event.target))) dismissForLayout(); };
    window.addEventListener("resize", dismissForLayout);
    window.addEventListener("scroll", dismissForScroll, true);
    if (page) openOverPage(dialog); else openModal(dialog);
    const releaseHidden = closeWhenHidden(dialog, dismissForLayout);
    if (!page) (dialog.querySelector<HTMLElement>(".primary-action:not(:disabled)") ?? dialog.querySelector<HTMLElement>("button:not(:disabled):not(.action-menu-close), a[href]") ?? dialog.querySelector<HTMLElement>("button:not(:disabled), a[href]"))?.focus();
    return () => {
      releaseHidden();
      window.removeEventListener("resize", dismissForLayout);
      window.removeEventListener("scroll", dismissForScroll, true);
      if (restoreFocus && trigger?.isConnected && (dialog.contains(document.activeElement) || document.activeElement === document.body || document.activeElement === trigger)) restoreFocusTo(trigger);
    };
  });
</script>

<svelte:window bind:innerWidth={viewportWidth} bind:innerHeight={viewportHeight} onpointerdown={(event) => { if (dialog?.open && !dialog.contains(event.target as Node)) onClose(); }} />
<dialog bind:this={dialog} bind:clientWidth={menuWidth} bind:clientHeight={menuHeight} class={`action-menu ${className}`} class:context-menu={anchored} class:dropdown-menu={anchored} {role} aria-label={label} aria-modal={page ? undefined : "true"} style:left={anchored ? `${position.left}px` : undefined} style:top={anchored ? `${position.top}px` : undefined} style:max-height={anchored ? `${position.maxHeight}px` : undefined} style:--menu-player-height={`${Math.max(0, playerHeight)}px`} onclose={onClose} oncancel={(event) => { event.preventDefault(); onClose(); }} onclick={(event) => { keepFromLabel(dialog, event); if (event.target === dialog) onClose(); }} onkeydown={handleKeydown}>
  {#if title}<header><div class="action-menu-heading"><strong>{title}</strong>{#if subtitle}<small>{subtitle}</small>{/if}{#if badge}{@render badge()}{/if}</div><button class="action-menu-close" aria-label={closeLabel} onclick={onClose}>×</button></header>{/if}
  {@render children()}
</dialog>

<style>
  :global(.action-menu) { position:fixed;z-index:100;box-sizing:border-box;inset:8px 0 calc(var(--menu-player-height,var(--player-height,90px)) + 8px);margin:auto;width:min(320px,calc(100vw - 16px));max-height:calc(100dvh - var(--menu-player-height,var(--player-height,90px)) - 16px);overflow:auto; }
  :global(.action-menu:not(.context-menu)) { padding:8px;border:1px solid var(--context-menu-border,var(--line));border-radius:var(--preset-corner, 10px);background:var(--context-menu-surface,var(--surface));color:var(--context-menu-text,var(--text));box-shadow:0 20px 80px #0008; }
  :global(.action-menu.context-menu) {
    inset:auto;margin:0;
    --context-menu-border:var(--line);
    --context-menu-text:var(--text);
    --context-menu-muted:var(--muted);
    --context-menu-hover:color-mix(in srgb,var(--accent) 13%,var(--surface));
    --context-menu-primary:color-mix(in srgb,var(--accent) 18%,var(--surface));
  }
  :global(.action-menu::backdrop) { background:#0006; }
  :global(.action-menu.context-menu::backdrop) { background:transparent; }
  header { display:flex;align-items:center;gap:8px;padding:2px 4px 6px;border-bottom:1px solid var(--context-menu-border,var(--line));margin-bottom:4px;color:var(--context-menu-muted,var(--muted));font-size:11px; }
  .action-menu-heading { flex:1;min-width:0; }
  strong,small { display:block;overflow:hidden;text-overflow:ellipsis;white-space:nowrap; }
  small { margin-top:4px;color:var(--context-menu-muted,var(--muted));font-size:11px; }
  .action-menu-close { display:grid;place-items:center;flex:0 0 28px;width:28px;height:28px;min-width:28px;padding:0;border:0;border-radius:var(--preset-corner, 5px);background:transparent;color:inherit;font-size:22px;touch-action:manipulation; }
  :global(.action-menu>button),:global(.action-menu .source-row) { display:flex;align-items:center;gap:12px;box-sizing:border-box;width:100%;min-height:36px;padding:5px 9px;border:0;border-radius:var(--preset-corner, 5px);background:transparent;color:var(--context-menu-text,var(--text));font:inherit;font-size:13px;line-height:1.3;text-align:left;white-space:normal;overflow-wrap:anywhere;touch-action:manipulation; }
  :global(.action-menu>button>span) { min-width:0; }
  :global(.action-menu>button:hover),:global(.action-menu .source-row:hover),.action-menu-close:hover { background:var(--context-menu-hover,var(--raised)); }
  :global(.action-menu>button.menu-section),:global(.action-menu .source-row.menu-section) { margin-top:5px;padding-top:7px;border-top:1px solid var(--context-menu-border,var(--line));border-top-left-radius:0;border-top-right-radius:0; }
  :global(.action-menu>button.primary-action) { margin:3px 0;background:var(--context-menu-primary,color-mix(in srgb,var(--accent) 18%,var(--surface)));font-weight:650; }
  :global(.action-menu>button.primary-action:hover) { background:var(--context-menu-hover,var(--raised)); }
  :global(.action-menu>button.destructive) { color:var(--danger,#e79a93); }
  :global(.action-menu button:disabled) { opacity:.55; }
  :global(.action-menu svg[aria-hidden="true"]) { display:block;flex:0 0 20px;color:var(--context-menu-muted,var(--muted)); }
  :global(.action-menu>button.primary-action svg[aria-hidden="true"]) { color:var(--accent); }
  :global(.action-menu .source-row),:global(.action-menu .source-row.menu-section) { padding:0;flex-direction:column;align-items:stretch;gap:0; }
  :global(.action-menu .source-row .source-link) { display:flex;align-items:center;gap:12px;width:100%;min-height:35px;padding:5px 9px;border:0;border-radius:var(--preset-corner, 5px);background:transparent;color:var(--context-menu-text,var(--text));font:inherit;font-size:13px;text-align:left; }
  :global(.action-menu .source-row .source-link:hover) { background:transparent; }
  :global(.action-menu button:focus-visible),:global(.action-menu a:focus-visible) { outline:2px solid var(--accent);outline-offset:1px; }
  @media (max-width:600px) { :global(.action-menu>button),:global(.action-menu .source-row .source-link) { min-height:42px; } }
  @media (min-width:601px) {
    :global(.action-menu:not(.context-menu)) { padding:5px;border-radius:var(--preset-corner, 6px);box-shadow:0 8px 28px #0007; }
    :global(.action-menu>button) { min-height:32px;gap:10px;padding:4px 8px;border-radius:var(--preset-corner, 3px); }
    :global(.action-menu>button.primary-action) { margin:1px 0;font-weight:600; }
    :global(.action-menu svg[aria-hidden="true"]) { width:18px;height:18px;flex-basis:18px; }
    :global(.action-menu>button.menu-section),:global(.action-menu .source-row.menu-section) { margin-top:4px; }
    :global(.action-menu .source-row .source-link) { min-height:31px;gap:10px;padding:4px 8px; }
  }
  @media (max-width: PHONE_MAX_WIDTH) { .action-menu-close { flex:0 0 44px; width:44px; height:44px; min-width:44px; } :global(.action-menu>button),:global(.action-menu .source-row) { min-height:44px; } }
</style>
