<script lang="ts">
  import { hasOtherPlaybackOutput, type OutputController, type SpeakerStatus } from "./lib/speaker-output";
  import { webDevice } from "./lib/web-device.svelte";

  let { output, variant = "bar" }: { output: OutputController; variant?: "bar" | "phone" | "menu" } = $props();
  let status = $state<SpeakerStatus | null>(null);
  let target = $state<"device" | "daemon">("device");
  let busy = $state(false);
  let error = $state<string | null>(null);
  const remoteAvailable = $derived(hasOtherPlaybackOutput(status));
  const remoteActive = $derived(target === "daemon" && !status?.ownDevice);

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

{#snippet outputChoices()}
  <select aria-label="Playback output" value={target} disabled={busy}
    onchange={(event) => void choose((event.currentTarget as HTMLSelectElement).value as "device" | "daemon")}>
    <option value="device">This device</option>
    <option value="daemon" disabled={!remoteAvailable}>{status?.serverName || "Server"} speakers</option>
  </select>
{/snippet}

{#if remoteAvailable || remoteActive}
  {#if variant === "phone" || variant === "bar"}
    <label class={`output-icon output-${variant}`} class:remote={remoteActive} title={remoteActive ? "Playing on the server speakers" : "Playing on this device"}>
      <svg aria-hidden="true" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="2.5" width="12" height="19" rx="2.5"/><circle cx="12" cy="14.5" r="3.2"/><circle cx="12" cy="7" r=".6"/></svg>
      {@render outputChoices()}
      {#if remoteActive}<span class="output-remote" role="status">Controlling the server speakers</span>{/if}
    </label>
  {:else}
    <label class="output-selector"><span>Output</span>{@render outputChoices()}</label>
    {#if remoteActive}<span class="output-remote-visible" role="status">Controlling the server speakers</span>{/if}
  {/if}
{/if}
{#if error}<span role="alert" class="output-remote">{error}</span>{/if}

<style>
  .output-selector { display: flex; gap: 8px; align-items: center; font-size: 13px; }
  .output-selector select { background: var(--raised); color: var(--text); border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); padding: 4px 6px; font-size: 13px; }
  .output-remote-visible { color: var(--muted); font-size: 12px; }
  .output-remote { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .output-icon { position: relative; display: grid; place-items: center; flex: 0 0 auto; padding: 0; border: 0; border-radius: var(--preset-corner, 8px); background: transparent; color: var(--muted); cursor: pointer; }
  .output-bar { width: 28px; height: 28px; }
  .output-phone { width: 48px; height: 48px; }
  .output-icon.remote { color: var(--accent); }
  .output-icon select { position: absolute; inset: 0; width: 100%; height: 100%; opacity: 0; font-size: 16px; cursor: pointer; }
</style>
