<script lang="ts">
  import type { Snippet } from "svelte";

  let { headingId, title, id, class: extraClass, summary, level = 2, open = $bindable(false), children }: {
    headingId: string;
    title: string;
    id?: string;
    class?: string;
    summary?: string;
    level?: 2 | 3;
    open?: boolean;
    children: Snippet;
  } = $props();
</script>

<details class={["settings-group", "settings-disclosure", extraClass]} {id} aria-labelledby={headingId} bind:open>
  <summary>
    <svelte:element this={level === 2 ? "h2" : "h3"} id={headingId} class="settings-disclosure-heading">{title}</svelte:element>
    {#if summary}<small>{summary}</small>{/if}
  </summary>
  <div class="settings-disclosure-body">{@render children()}</div>
</details>
