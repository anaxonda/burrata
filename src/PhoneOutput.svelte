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
  let device = $state("");
  $effect(() => {
    const sync = () => {
      device = output?.speakers?.ownDevice || (output?.current === "daemon"
        ? output.speakers?.serverName || "Server"
        : browser ? "This browser" : output ? "This device" : "This computer");
    };
    sync();
    return output?.onChange(sync);
  });
  function share(start = false) {
    open = false;
    onSharing(start);
  }
</script>

<button class="device-chip" class:sharing={sharing !== "off"} title={device} aria-label={`Playback and sharing · ${device}`} aria-haspopup="dialog" onclick={() => open = true}>
  <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8">
    <rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><circle cx="12" cy="7" r=".6"/>
  </svg>
</button>
{#if open}
  <dialog class="phone-actions" use:modalDialog={() => open = false} aria-label="Playback and sharing">
    <h2>Play on</h2>
    {#if output}
      {#if !output.speakers?.available}<p>{device}</p>{/if}
      <OutputSelector {output} variant="menu" />
    {:else}
      <p>{device}</p>
    {/if}
    <button onclick={() => share()}>Share on network · {sharing === "off" ? "Off" : "On · QR"}</button>
    <button onclick={() => share(true)}>{sharing === "party" ? "Manage party" : "Start party"}</button>
    <button onclick={() => open = false}>Done</button>
  </dialog>
{/if}

<style>
  .device-chip { display:grid; place-items:center; padding:0; border:0; background:transparent; color:var(--muted); }
  .device-chip.sharing { background:#ac006e; color:white; }
</style>
