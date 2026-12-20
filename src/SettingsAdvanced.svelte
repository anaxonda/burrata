<script lang="ts">
  import type { Snippet } from "svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";

  let { id, summary = "", children }: { id: string; summary?: string; children: Snippet } = $props();
</script>

<SettingsDisclosure open={false} {id} headingId={`${id}-title`} title="Advanced" {summary}>
  {@render children()}
</SettingsDisclosure>
