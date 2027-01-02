<script lang="ts">
  // The one tab strip: role=tablist/tab with aria-selected, roving tabindex and arrow keys. Wide layouts wrap; phone
  // widths scroll sideways (phone-layout.css, `.section-switcher`); it never turns into a <select>.
  import type { Snippet } from "svelte";
  export interface TabItem {
    id: string;
    label: string;
    disabled?: boolean;
    title?: string;
    /** Small dot after the label (for example "update available"). */
    badge?: string;
    describedby?: string;
    dividerBefore?: boolean;
    /** What the tab lists (lib/print-theme.ts sectionKind): colours its mark. */
    kind?: string;
  }
  let { items, value, onchange, label, class: className = "", orientation = "horizontal", tab }: {
    items: readonly TabItem[]; value: string; onchange: (id: string) => void;
    /** Accessible name of the tab list. */
    label: string; class?: string; orientation?: "horizontal" | "vertical";
    /** Optional custom content for a tab (defaults to its label). */
    tab?: Snippet<[TabItem]>;
  } = $props();
  let list = $state<HTMLElement>();
  const enabled = $derived(items.filter(item => !item.disabled));
  function keydown(event: KeyboardEvent, id: string) {
    const keys = orientation === "vertical" ? ["ArrowDown", "ArrowUp"] : ["ArrowRight", "ArrowLeft"];
    if (!keys.includes(event.key) && event.key !== "Home" && event.key !== "End") return;
    const at = enabled.findIndex(item => item.id === id);
    const nextIndex = event.key === "Home" ? 0 : event.key === "End" ? enabled.length - 1 : (at + (event.key === keys[0] ? 1 : -1) + enabled.length) % enabled.length;
    const next = enabled[nextIndex];
    if (!next) return;
    event.preventDefault();
    onchange(next.id);
    queueMicrotask(() => list?.querySelector<HTMLElement>(`[data-tab-id="${CSS.escape(next.id)}"]`)?.focus());
  }
  // A strip that scrolls sideways shows its selected tab whole.
  $effect(() => {
    const strip = list, tab = [...strip?.children ?? []].find(child => child instanceof HTMLElement && child.dataset.tabId === value);
    if (!strip || !tab || strip.scrollWidth <= strip.clientWidth) return;
    const outer = strip.getBoundingClientRect(), inner = tab.getBoundingClientRect();
    if (inner.left < outer.left || inner.right > outer.right) strip.scrollLeft += inner.left - outer.left - (outer.width - inner.width) / 2;
  });
  const focusable = $derived(items.some(item => item.id === value && !item.disabled) ? value : enabled[0]?.id);
</script>

<div class={`tabs-strip section-switcher ${className}`} role="tablist" aria-label={label} aria-orientation={orientation} bind:this={list}>
  {#each items as item (item.id)}
    <button type="button" role="tab" data-tab-id={item.id} data-kind={item.kind} aria-selected={item.id === value} aria-disabled={item.disabled ? "true" : undefined} disabled={item.disabled}
      class:divider-before={item.dividerBefore} aria-describedby={item.describedby} title={item.title} tabindex={item.id === focusable ? 0 : -1}
      onclick={() => { if (!item.disabled && item.id !== value) onchange(item.id); }} onkeydown={event => keydown(event, item.id)}>
      {#if tab}{@render tab(item)}{:else}{item.label}{/if}{#if item.badge}<span class="tab-badge" role="img" aria-label={item.badge}></span>{/if}
    </button>
  {/each}
</div>

<style>
  .tabs-strip[aria-orientation="horizontal"] .divider-before { position: relative; margin-inline-start: .75rem; }
  .tabs-strip[aria-orientation="horizontal"] .divider-before::before {
    content: "";
    position: absolute;
    inset-block: 20%;
    inset-inline-start: -.55rem;
    width: 1px;
    background: var(--border);
    pointer-events: none;
  }
  .tab-badge { display: inline-block; width: 8px; height: 8px; margin-left: 6px; border-radius: 50%; background: var(--accent); vertical-align: middle; }
</style>
