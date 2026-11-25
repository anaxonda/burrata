<script lang="ts">
  import type { Snippet } from "svelte";
  import InfoPopover from "./InfoPopover.svelte";

  // One settings row: label (with an optional short hint) on the left, the
  // control on the right, and optional longer help behind an (i) button.
  // `wrap` puts label and control in one <label> so the whole row toggles a
  // checkbox or focuses a select; use wrap={false} for buttons or groups.
  let { label, hint = "", info = "", infoLabel = "", id = undefined, indent = false, wrap = true, wide = false, children }: {
    label: string;
    hint?: string;
    info?: string;
    infoLabel?: string;
    id?: string;
    indent?: boolean;
    wrap?: boolean;
    /** Wider control column, e.g. for a path field with a button. */
    wide?: boolean;
    children: Snippet;
  } = $props();
</script>

<div class="setting-row" class:indent class:wide-control={wide} {id}>
  {#if wrap}
    <label class="setting-row-main">
      <span class="setting-row-text"><span class="setting-row-label">{label}</span>{#if hint}<small>{hint}</small>{/if}</span>
      <span class="setting-row-control">{@render children()}</span>
    </label>
  {:else}
    <div class="setting-row-main">
      <span class="setting-row-text"><span class="setting-row-label">{label}</span>{#if hint}<small>{hint}</small>{/if}</span>
      <span class="setting-row-control">{@render children()}</span>
    </div>
  {/if}
  {#if info}<span class="setting-row-info"><InfoPopover label={infoLabel || `About ${label.toLowerCase()}`}>{info}</InfoPopover></span>{/if}
</div>
