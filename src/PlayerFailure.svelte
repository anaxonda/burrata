<script lang="ts">
  /** Shown by the desktop window when its background player is not there (`player_window`). */
  import { onMount } from "svelte";
  import Dialog from "./Dialog.svelte";
  import { listen } from "./lib/api";

  let failure = $state<string | null>(null);

  function choose(choice: "retry" | "single-program" | "quit") {
    if (choice === "retry") failure = null;
    // A command, not an event: the window process sees who asks.
    void window.__TAURI__?.core.invoke("player_failure_choice", { choice });
  }

  onMount(() => {
    if (!window.__TAURI__) return;
    let stopped = false;
    let stop: (() => void) | undefined;
    void listen<string | null>("player-failure", event => { failure = event.payload; })
      .then(unlisten => { if (stopped) unlisten(); else stop = unlisten; })
      .catch(() => {});
    return () => { stopped = true; stop?.(); };
  });
</script>

{#if failure}
  <Dialog title="Burrata can’t play" class="player-failure" closeDisabled onClose={() => {}}>
    <p>{failure}</p>
    {#snippet footer()}
      <button type="button" onclick={() => choose("quit")}>Quit</button>
      <button type="button" onclick={() => choose("single-program")}>Open without the background player</button>
      <button type="button" class="primary" onclick={() => choose("retry")}>Retry</button>
    {/snippet}
  </Dialog>
{/if}

<style>
  /* Nothing works behind it: there is nothing to close it to. */
  :global(.app-dialog.player-failure .app-dialog-close) { display: none; }
  /* On the sheet the last button keeps as much room below as at its sides. */
  :global(.app-dialog.player-failure.phone-dialog .app-dialog-footer) { margin-bottom: 0; padding-bottom: 9px; }
</style>
