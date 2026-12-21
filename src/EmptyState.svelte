<script lang="ts">
  /** The one empty state: an icon, one line (plus an optional hint) and an optional action, same on phone and desktop. */
  import type { Snippet } from "svelte";
  type Icon = "music" | "search" | "download" | "history" | "folder" | "heart" | "list" | "note" | "radio";
  let { title = "", hint = "", icon = "music", compact = false, tag = "div", class: className = "", role, children, action }: {
    title?: string; hint?: string; icon?: Icon | "none"; /** Tighter padding inside a card or accordion. */ compact?: boolean; /** Use "li" or "p" where the surrounding markup needs it. */ tag?: "div" | "li" | "p"; class?: string; role?: string;
    /** Custom content instead of title/hint; use .empty-title and .empty-hint inside. */ children?: Snippet; action?: Snippet;
  } = $props();
  const PATHS: Record<Icon, string> = {
    music: "M9 18V5l11-2v13M9 18a3 3 0 1 1-3-3 3 3 0 0 1 3 3Zm11-2a3 3 0 1 1-3-3 3 3 0 0 1 3 3Z",
    search: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14Zm9 16-4-4",
    download: "M12 4v11m0 0-4-4m4 4 4-4M5 20h14",
    history: "M4 12a8 8 0 1 0 3-6.2M4 4v4h4M12 8v4l3 2",
    folder: "M3 6a1 1 0 0 1 1-1h5l2 2h8a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1Z",
    heart: "M12 20s-7-4.4-7-10a4 4 0 0 1 7-2.5A4 4 0 0 1 19 10c0 5.6-7 10-7 10Z",
    list: "M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01",
    note: "M6 3h9l3 3v15H6Zm3 8h6m-6 4h6",
    radio: "M4 9h16v11H4Zm4-5 8 5M8 14.5h.01M12 14.5h6",
  };
</script>

<svelte:element this={tag} class={`empty-state ${compact ? "compact" : ""} ${className}`} {role}>
  {#if icon !== "none"}<svg class="empty-icon" viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d={PATHS[icon]} /></svg>{/if}
  {#if children}{@render children()}{:else}{#if title}<span class="empty-title">{title}</span>{/if}{#if hint}<span class="empty-hint">{hint}</span>{/if}{/if}
  {#if action}<span class="empty-action">{@render action()}</span>{/if}
</svelte:element>

<style>
  .empty-state { display: flex; flex-direction: column; align-items: center; gap: 6px; margin: 0; padding: clamp(28px, 9vh, 72px) 20px; color: var(--muted); font-size: 14px; line-height: 1.5; text-align: center; list-style: none; box-sizing: border-box; }
  .empty-state.compact { padding: 12px 16px; }
  .empty-icon { box-sizing: content-box; padding: 12px; border-radius: 50%; background: color-mix(in srgb, var(--muted) 14%, transparent); color: var(--muted); margin-bottom: 4px; }
  .empty-state :global(.empty-title) { color: var(--text); font-size: 15px; font-weight: 600; margin: 0; }
  .empty-state :global(.empty-hint) { max-width: 380px; margin: 0; font-size: 13px; color: var(--muted); }
  .empty-action { margin-top: 8px; }
</style>
