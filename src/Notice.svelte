<script lang="ts">
  /** The one inline notice: a muted line; `error` turns it red. Styling: `.notice` in style.css. */
  import type { Snippet } from "svelte";
  let { kind = "info", role, class: className = "", children, action }: {
    kind?: "info" | "error"; role?: "status" | "alert" | "none"; class?: string; children: Snippet; /** Optional trailing button (Retry, Undo). */ action?: Snippet;
  } = $props();
  const resolvedRole = $derived(role === "none" ? undefined : role ?? (kind === "error" ? "alert" : "status"));
</script>

<p class={`notice ${kind === "error" ? "error" : ""} ${className}`.trim()} role={resolvedRole}>{@render children()}{#if action} {@render action()}{/if}</p>
