<script lang="ts">
  // Test harness: a page header with a search slot (as App renders it) and a page with a docking ListHeader.
  import ListHeader from "./ListHeader.svelte";
  import { headerDock } from "./lib/header-dock.svelte";
  let { host = true }: { host?: boolean } = $props();
  $effect(() => { headerDock.host = host; return () => { headerDock.host = false; }; });
</script>

<header><div class="header-search-slot" data-testid="slot">{@render headerDock.content?.()}</div></header>
<section data-testid="page"><ListHeader dock listName="Tracks" /><div data-testid="scroller"></div></section>
