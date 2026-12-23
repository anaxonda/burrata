<!-- Test harness: a FilterPanel with its own reactive state. -->
<script lang="ts">
  import FilterPanel from "./FilterPanel.svelte";
  import type { ListFilterSpec, ListFilterState } from "./lib/list-filters";
  let { spec, initial, onchange }: { spec: ListFilterSpec; initial: ListFilterState; onchange: (state: ListFilterState) => void } = $props();
  // svelte-ignore state_referenced_locally
  let filter = $state(initial);
</script>

<FilterPanel {spec} bind:filter {onchange} />
