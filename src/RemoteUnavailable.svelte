<script lang="ts">
  import { call } from "./lib/api";

  let { message, retry = () => location.reload() }: { message: string; retry?: () => void } = $props();
  let busy = $state(false);
  let error = $state("");

  async function useLocal(): Promise<void> {
    busy = true;
    error = "";
    try {
      await call("remote_set_enabled", { enabled: false });
      retry();
    } catch (failure) {
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not switch.";
      busy = false;
    }
  }
</script>

<main class="pair-browser" aria-labelledby="remote-unavailable-title">
  <h1 id="remote-unavailable-title">Cannot reach your Burrata server</h1>
  <p role="alert">{message}</p>
  <div style="display:flex;gap:8px;flex-wrap:wrap">
    <button type="button" disabled={busy} onclick={retry}>Try again</button>
    <button type="button" disabled={busy} onclick={() => void useLocal()}>Use this computer's library</button>
  </div>
  {#if error}<p role="alert">{error}</p>{/if}
</main>
