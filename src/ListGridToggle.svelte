<script lang="ts">
  let { value, itemLabel, groupLabel, onchange }: {
    value: "list" | "grid";
    itemLabel: string;
    groupLabel: string;
    onchange: (layout: "list" | "grid") => void;
  } = $props();
</script>

<div class="layout-toggle section-switcher" role="group" aria-label={groupLabel}>
  <button type="button" aria-label={`View ${itemLabel} as a list`} aria-pressed={value === "list"} onclick={() => onchange("list")}><span aria-hidden="true">☰</span> List</button>
  <button type="button" aria-label={`View ${itemLabel} as a grid`} aria-pressed={value === "grid"} onclick={() => onchange("grid")}><span aria-hidden="true">▦</span> Grid</button>
</div>

<style>
  .layout-toggle { display: inline-flex; flex: none; gap: .25rem; }
</style>
