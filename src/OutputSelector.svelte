<script lang="ts">
  import type { OutputController, SpeakerStatus } from "./lib/speaker-output";

  let { output }: { output: OutputController } = $props();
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

{#if status?.available}
  <label class="output-selector">
    <span>Output</span>
    <select
      aria-label="Playback output"
      value={target}
      disabled={busy}
      onchange={(event) => void choose((event.currentTarget as HTMLSelectElement).value as "device" | "daemon")}
    >
      <option value="device">This device</option>
      <option value="daemon">{status.serverName || "Server"} speakers</option>
    </select>
  </label>
  {#if target === "daemon"}<span class="output-remote" role="status">Controlling the server speakers</span>{/if}
{:else if status && status.reason}
  <span class="output-unavailable" title={status.reason}>Server speakers unavailable: {status.reason}</span>
{/if}
{#if error}<span role="alert" class="output-error">{error}</span>{/if}

<style>
  .output-selector { display: inline-flex; gap: 0.4rem; align-items: center; }
  select { background: #1d2a1d; color: #e6f5c9; border: 1px solid #5a7a3a; border-radius: 0.5rem; padding: 0.3rem 0.5rem; }
  .output-remote { color: #e6f5c9; }
  .output-unavailable { color: #a9b59b; max-width: 22rem; }
  .output-error { background: #3a1d1d; color: #ffd0d0; padding: 0.25rem 0.5rem; border-radius: 0.4rem; }
</style>
