<script lang="ts">
  import { hasOtherPlaybackOutput, type OutputController } from "./lib/speaker-output";
  import { modalDialog } from "./lib/modal-dialog";
  import OutputSelector from "./OutputSelector.svelte";

  let { output, browser = false }: { output?: OutputController | null; browser?: boolean } = $props();
  let open = $state(false);
  let device = $state("");
  let canSwitchOutput = $state(false);
  $effect(() => {
    const sync = () => {
      const speakers = output?.speakers;
      const available = hasOtherPlaybackOutput(speakers);
      canSwitchOutput = available;
      if (!available) open = false;
      device = output?.current === "daemon"
        ? speakers?.serverName || "Server"
        : browser ? "This browser" : "This device";
    };
    sync();
    return output?.onChange(sync);
  });
</script>

{#if output && canSwitchOutput}
  <button class="device-chip" title={device} aria-label={`Play on · ${device}`} aria-haspopup="dialog" onclick={() => open = true}>
    <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8">
      <rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><circle cx="12" cy="7" r=".6"/>
    </svg>
  </button>
  {#if open}
    <dialog class="phone-actions" use:modalDialog={{ onCancel: () => open = false, outside: true }} aria-label="Play on">
      <h2>Play on</h2>
      <OutputSelector {output} variant="menu" />
      <button onclick={() => open = false}>Done</button>
    </dialog>
  {/if}
{/if}

<style>
  .device-chip { display:grid; place-items:center; padding:0; border:0; background:transparent; color:var(--muted); }
</style>
