<script lang="ts">
  /** The one empty state: a muted single line (plus an optional hint and an optional action). */
  import type { Snippet } from "svelte";
  let { title = "", hint = "", tag = "div", class: className = "", role, children, action }: {
    title?: string; hint?: string; /** Use "li" or "p" where the surrounding markup needs it. */ tag?: "div" | "li" | "p"; class?: string; role?: string;
    /** Custom content instead of title/hint; use .empty-title and .empty-hint inside. */ children?: Snippet; action?: Snippet;
  } = $props();
</script>

<svelte:element this={tag} class={`empty-state ${className}`} {role}>
  {#if children}{@render children()}{:else}{#if title}<span class="empty-title">{title}</span>{/if}{#if hint}<span class="empty-hint">{hint}</span>{/if}{/if}
  {#if action}<span class="empty-action">{@render action()}</span>{/if}
</svelte:element>

<style>
  .empty-state { display: flex; flex-direction: column; align-items: center; gap: 4px; margin: 0; padding: 24px 16px; color: var(--muted); font-size: 13px; line-height: 1.5; text-align: center; list-style: none; }
  .empty-state :global(.empty-title) { color: var(--muted); font-size: 13px; font-weight: 500; margin: 0; }
  .empty-state :global(.empty-hint) { max-width: 380px; margin: 0; font-size: 12px; }
  .empty-action { margin-top: 6px; }
</style>
