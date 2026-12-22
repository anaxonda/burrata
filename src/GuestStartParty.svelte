<script lang="ts">
  import PartyHat from "./PartyHat.svelte";

  /** A menu entry, shown when the host allows this guest to start a party and can run one. */
  let { allowed, start, notify, buttonClass }: {
    allowed: boolean;
    start: () => Promise<{ active: boolean }>;
    notify: (message: string, failed: boolean) => void;
    buttonClass: string;
  } = $props();
  let busy = $state(false);

  async function startParty(): Promise<void> {
    if (!allowed || busy) return;
    busy = true;
    try {
      if ((await start()).active !== true) throw new Error();
      notify("Party started on the host.", false);
    } catch {
      notify("Could not start a party. Ask the host to check your access.", true);
    } finally {
      busy = false;
    }
  }
</script>

{#if allowed}
  <button type="button" class={buttonClass} disabled={busy} onclick={() => void startParty()}><PartyHat size={20} /><span>{busy ? "Starting party…" : "Start a party"}</span></button>
{/if}
