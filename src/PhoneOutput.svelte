<script lang="ts">
  import type { OutputController } from "./lib/speaker-output";
  import { modalDialog } from "./lib/modal-dialog";
  import OutputSelector from "./OutputSelector.svelte";

  let { output, sharing, onSharing, browser = false }: {
    output?: OutputController | null;
    sharing: "off" | "sharing" | "party";
    onSharing: (startParty?: boolean) => void;
    browser?: boolean;
  } = $props();
  let open = $state(false);
  let remote = $state("");
  $effect(() => {
    const sync = () => remote = output?.current === "daemon" ? output.speakers?.serverName || "Server" : "";
    sync();
    return output?.onChange(sync);
  });
  function share(start = false) {
    open = false;
    onSharing(start);
  }
</script>

<button class="device-chip" class:sharing={sharing !== "off"} aria-haspopup="dialog" onclick={() => open = true}>
  {remote || (browser ? "This browser" : "This device")} ▴
</button>
{#if open}
  <dialog class="phone-actions" use:modalDialog={() => open = false} aria-label="Playback and sharing">
    <h2>Play on</h2>
    {#if output}
      {#if !output.speakers?.available}<p>{browser ? "This browser" : "This device"}</p>{/if}
      <OutputSelector {output} variant="menu" />
    {:else}
      <p>{browser ? "This browser" : "This device"}</p>
    {/if}
    <button onclick={() => share()}>Share on network · {sharing === "off" ? "Off" : "On · QR"}</button>
    <button onclick={() => share(true)}>{sharing === "party" ? "Manage party" : "Start party"}</button>
    <button onclick={() => open = false}>Done</button>
  </dialog>
{/if}

<style>
  .device-chip { max-width:75%; border-radius:24px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
  .device-chip.sharing { background:#ac006e; color:white; }
</style>
