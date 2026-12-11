<script lang="ts">
  import OutputSelector from "./OutputSelector.svelte";
  import { downloadToThisDevice } from "./lib/guest-store";
  import type { HttpTransport } from "./lib/http-transport";
  import type { SavedClientSession } from "./lib/playback-backend";
  import type { Track } from "./lib/types";
  import type { WebPlayer } from "./lib/web-player";

  let { player, http, guest }: { player: WebPlayer; http: HttpTransport; guest: boolean } = $props();
  let current = $state<Track | null>(null);
  let other = $state<SavedClientSession | null>(null);
  let error = $state("");

  async function refreshOther() {
    other = await player.otherSession();
  }

  $effect(() => {
    const source = player.output ?? player.backend;
    current = source.snapshot().track;
    const stop = source.on("native-playback-state", (payload) => {
      current = (payload as { track: Track | null }).track;
    });
    void refreshOther();
    const refresh = () => { if (!document.hidden) void refreshOther(); };
    document.addEventListener("visibilitychange", refresh);
    const timer = setInterval(refresh, 15_000);
    return () => {
      stop();
      document.removeEventListener("visibilitychange", refresh);
      clearInterval(timer);
    };
  });

  const otherTrack = $derived(other ? other.session.queue[other.session.index] : null);

  async function continueHere() {
    if (!other) return;
    error = "";
    try {
      await player.continueHere(other);
      other = null;
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    }
  }

  async function download() {
    if (!current) return;
    error = "";
    try {
      await downloadToThisDevice(current.id, { sign: (id) => http.signStream(id) });
    } catch (failure) {
      error = failure instanceof Error ? failure.message : String(failure);
    }
  }
</script>

<div class="web-player-extras" role="region" aria-label="This device">
  {#if player.output && !guest}<OutputSelector output={player.output} />{/if}
  {#if other && otherTrack}
    <button type="button" class="continue-here" onclick={continueHere}>
      Continue here: {otherTrack.title} (from {other.deviceName})
    </button>
  {/if}
  {#if current}
    <button type="button" class="download-here" onclick={download}>Download to this device</button>
  {/if}
  {#if error}<span role="alert">{error}</span>{/if}
</div>

<style>
  .web-player-extras {
    position: fixed;
    bottom: 7.5rem;
    right: 0.75rem;
    flex-wrap: wrap;
    justify-content: flex-end;
    max-width: calc(100vw - 1.5rem);
    z-index: 1000;
    display: flex;
    gap: 0.5rem;
    align-items: center;
    font-size: 0.8rem;
  }
  .web-player-extras:empty { display: none; }
  button { padding: 0.35rem 0.75rem; border-radius: 0.5rem; cursor: pointer; background: #1d2a1d; color: #e6f5c9; border: 1px solid #5a7a3a; box-shadow: 0 2px 8px #0008; }
  span[role="alert"] { background: #3a1d1d; color: #ffd0d0; padding: 0.25rem 0.5rem; border-radius: 0.4rem; }
</style>
