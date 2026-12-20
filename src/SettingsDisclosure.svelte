<script lang="ts">
  import type { Snippet } from "svelte";

  let { headingId, title, id, class: extraClass, summary, level = 2, open = $bindable(undefined), children }: {
    headingId: string;
    title: string;
    id?: string;
    class?: string;
    summary?: string;
    level?: 2 | 3;
    open?: boolean;
    children: Snippet;
  } = $props();
  // Level-2 groups start unfolded; a group the user folded (or unfolded) stays that way, remembered per heading.
  const key = `burrata.settings.fold.${headingId}`;
  function stored(): boolean | null {
    try { const value = localStorage.getItem(key); return value === "closed" ? false : value === "open" ? true : null; } catch { return null; }
  }
  if (open === undefined) open = stored() ?? (level === 2);
  function remember() { try { localStorage.setItem(key, open ? "open" : "closed"); } catch { /* storage unavailable */ } }
</script>

<details class={["settings-group", "settings-disclosure", extraClass]} {id} aria-labelledby={headingId} bind:open ontoggle={remember}>
  <summary>
    <svelte:element this={level === 2 ? "h2" : "h3"} id={headingId} class="settings-disclosure-heading">{title}</svelte:element>
    {#if summary}<small>{summary}</small>{/if}
  </summary>
  <div class="settings-disclosure-body">{@render children()}</div>
</details>
