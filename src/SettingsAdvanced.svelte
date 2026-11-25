<script lang="ts">
  import type { Snippet } from "svelte";

  // Per-page "Advanced" disclosure. Closed by default; Settings search and
  // automation focus open it (and any parent <details>) before focusing a
  // control inside it.
  let { id, summary = "", children }: { id: string; summary?: string; children: Snippet } = $props();
</script>

<details class="settings-group settings-advanced-group" {id}>
  <summary><span class="settings-advanced-title">Advanced</span>{#if summary}<small>{summary}</small>{/if}</summary>
  <div class="settings-advanced-body">{@render children()}</div>
</details>
