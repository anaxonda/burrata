<script lang="ts">
  import type { OutputController, SpeakerStatus } from "./lib/speaker-output";
  import { webDevice } from "./lib/web-device.svelte";

  let { output, variant = "bar" }: { output: OutputController; variant?: "bar" | "phone" | "menu" } = $props();
  let reasonOpen = $state(false);
  let status = $state<SpeakerStatus | null>(null);
  let target = $state<"device" | "daemon">("device");
  let busy = $state(false);
  let error = $state<string | null>(null);

  $effect(() => {
    const sync = () => {
      status = output.speakers;
      target = output.current;
      busy = output.switching;
      error = output.lastError;
      if (error) webDevice.error = error;
    };
    sync();
    const stop = output.onChange(sync);
    const poll = () => { if (!document.hidden) void output.refresh(); };
    const timer = setInterval(poll, 30_000);
    return () => { stop(); clearInterval(timer); };
  });

  async function choose(next: "device" | "daemon") {
    try {
      if (next === "daemon") await output.useDaemon();
      else await output.useDevice();
    } catch {
      /* the controller keeps the message for display */
    }
  }
</script>

{#if variant === "phone" || variant === "bar"}
  <!-- One speaker icon (48px in the Now Playing secondary row, 28px beside the volume). The select is laid over the icon so the platform picker opens. -->
  {#if status?.available}
    <label class={`output-icon output-${variant}`} class:remote={target === "daemon"} title={status.ownDevice ? `Playing on ${status.ownDevice.toLowerCase()}` : target === "daemon" ? "Playing on the server speakers" : "Playing on this device"}>
      <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><circle cx="12" cy="7" r=".6"/></svg>
      <select aria-label="Playback output" value={target} disabled={busy}
        onchange={(event) => void choose((event.currentTarget as HTMLSelectElement).value as "device" | "daemon")}>
        {#if status.ownDevice}
          <!-- The server is this device: one output, no "server" wording. -->
          <option value="daemon">{status.ownDevice}</option>
        {:else}
          <option value="device">This device</option>
          <option value="daemon">{status.serverName || "Server"} speakers</option>
        {/if}
      </select>
      {#if target === "daemon" && !status.ownDevice}<span class="output-remote" role="status">Controlling the server speakers</span>{/if}
    </label>
  {:else if status && status.reason && variant === "phone"}
    <span class="output-phone-unavailable">
      <button type="button" class="output-icon output-phone" aria-label={`Server speakers unavailable: ${status.reason}`} aria-expanded={reasonOpen} onclick={() => reasonOpen = !reasonOpen}>
        <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" opacity=".5"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><path d="M3 3l18 18"/></svg>
      </button>
      {#if reasonOpen}<span class="output-unavailable output-phone-reason" role="status">Server speakers unavailable: {status.reason}</span>{/if}
    </span>
  {:else if status && status.reason}
    <span class="output-icon output-bar" title={`Server speakers unavailable: ${status.reason}`}>
      <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" opacity=".5"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><path d="M3 3l18 18"/></svg>
      <span class="output-remote">Server speakers unavailable: {status.reason}</span>
    </span>
  {/if}
{:else if status?.available}
  <label class="output-selector"><span>Output</span>
    <select aria-label="Playback output" value={target} disabled={busy}
      onchange={(event) => void choose((event.currentTarget as HTMLSelectElement).value as "device" | "daemon")}>
      {#if status.ownDevice}
        <option value="daemon">{status.ownDevice}</option>
      {:else}
        <option value="device">This device</option>
        <option value="daemon">{status.serverName || "Server"} speakers</option>
      {/if}
    </select>
  </label>
  {#if target === "daemon" && !status.ownDevice}<span class="output-remote-visible" role="status">Controlling the server speakers</span>{/if}
{:else if status && status.reason}
  <span class="output-unavailable" title={status.reason}>Server speakers unavailable: {status.reason}</span>
{/if}
{#if error}<span role="alert" class="output-remote">{error}</span>{/if}

<style>
  .output-selector { display: flex; gap: 8px; align-items: center; font-size: 13px; }
  .output-selector select { background: var(--raised); color: var(--text); border: 1px solid var(--line); border-radius: 8px; padding: 4px 6px; font-size: 13px; }
  .output-remote-visible, .output-unavailable { color: var(--muted); font-size: 12px; }
  .output-remote { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .output-icon { position: relative; display: grid; place-items: center; flex: 0 0 auto; padding: 0; border: 0; border-radius: 8px; background: transparent; color: var(--muted); cursor: pointer; }
  .output-bar { width: 28px; height: 28px; }
  .output-phone { width: 48px; height: 48px; }
  .output-icon.remote { color: var(--accent); }
  .output-icon select { position: absolute; inset: 0; width: 100%; height: 100%; opacity: 0; font-size: 16px; cursor: pointer; }
  .output-phone-unavailable { position: relative; display: grid; }
  .output-phone-reason { position: absolute; z-index: 5; bottom: calc(100% + 6px); right: 0; width: max-content; max-width: min(260px, calc(100vw - 32px)); white-space: normal; padding: 8px 10px; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); color: var(--text); font-size: 13px; }
</style>
