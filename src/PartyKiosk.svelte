<script lang="ts">
  import { playable } from "./lib/api";
  import { partyTool, trackLine, type PartyHostState } from "./lib/party";

  let { onclose, intervalMs = 2000 }: { onclose: () => void; intervalMs?: number } = $props();
  let party = $state<PartyHostState | null>(null);
  let error = $state("");

  async function refresh(): Promise<void> {
    try {
      party = await partyTool<PartyHostState>("get_party");
      error = "";
    } catch {
      error = "Lost contact with the party.";
    }
  }
  $effect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), intervalMs);
    const key = (event: KeyboardEvent) => event.key === "Escape" && onclose();
    window.addEventListener("keydown", key);
    return () => { clearInterval(timer); window.removeEventListener("keydown", key); };
  });
  const playing = $derived(party?.nowPlaying ?? null);
</script>

<div class="kiosk" role="dialog" aria-modal="true" aria-label="Party display" data-testid="party-kiosk-view">
  <button class="kiosk-close" type="button" aria-label="Close" onclick={onclose}>✕</button>
  {#if party?.active}
    <section class="kiosk-now">
      {#if playing?.track.artworkUrl}<img src={playable(playing.track.artworkUrl)} alt="" />{/if}
      <h1 data-testid="kiosk-title">{playing?.track.title ?? "Nothing playing yet"}</h1>
      {#if playing}<h2>{playing.track.artist ?? ""}</h2>{/if}
      {#if playing?.addedBy}<p class="kiosk-by">added by {playing.addedBy}</p>{/if}
      <ol class="kiosk-next">
        {#each (party.queue ?? []).slice(0, 5) as item (item.entryId)}
          <li>{trackLine(item.track)}{#if item.addedBy} <small>· {item.addedBy}</small>{/if}</li>
        {/each}
      </ol>
    </section>
    <aside class="kiosk-join">
      <div class="kiosk-qr">{#if party.link?.qrSvg}{@html party.link.qrSvg}{/if}</div>
      <p>Scan to join and add tracks</p>
      <p class="kiosk-guests" data-testid="kiosk-guests">{party.connected ?? 0} here</p>
    </aside>
  {:else}
    <p class="kiosk-empty">{error || "No party is running."}</p>
  {/if}
</div>

<style>
  .kiosk { position: fixed; inset: 0; z-index: 1100; display: grid; grid-template-columns: 1fr minmax(16rem, 30vw); gap: 3vw; align-items: center; box-sizing: border-box; padding: max(4vw, env(safe-area-inset-top, 0px)) max(4vw, env(safe-area-inset-right, 0px)) max(4vw, env(safe-area-inset-bottom, 0px)) max(4vw, env(safe-area-inset-left, 0px)); background: #0b0b10; color: #fff; overflow: auto; }
  .kiosk-close { position: absolute; top: calc(env(safe-area-inset-top, 0px) + 0.5rem); right: 1rem; min-width: 44px; min-height: 44px; opacity: 0.6; z-index: 1; }
  .kiosk-now { min-width: 0; }
  .kiosk-now img { width: min(40vh, 40vw); aspect-ratio: 1; object-fit: cover; border-radius: 16px; }
  h1 { font-size: clamp(2rem, 6vw, 5rem); margin: 0.4em 0 0; overflow-wrap: anywhere; }
  h2 { font-size: clamp(1.2rem, 3vw, 2.4rem); margin: 0.2em 0; opacity: 0.8; font-weight: 400; }
  .kiosk-by { color: #e879f9; font-size: clamp(1rem, 2vw, 1.6rem); }
  .kiosk-next { margin: 1.5rem 0 0; padding-left: 1.2rem; font-size: clamp(1rem, 2vw, 1.5rem); opacity: 0.8; }
  .kiosk-join { text-align: center; }
  .kiosk-qr { background: #fff; border-radius: 14px; overflow: hidden; width: 100%; aspect-ratio: 1; }
  .kiosk-qr :global(svg) { width: 100%; height: 100%; display: block; }
  .kiosk-guests { color: #e879f9; }
  .kiosk-empty { grid-column: 1 / -1; text-align: center; font-size: 2rem; }
  /* Phone portrait: one column, the code under the song. */
  @media (max-width: 699px) and (orientation: portrait) {
    .kiosk { grid-template-columns: 1fr; align-content: start; gap: 1.5rem; padding-top: calc(env(safe-area-inset-top, 0px) + 3.5rem); }
    .kiosk-now img { width: min(70vw, 40vh); }
    h1 { font-size: clamp(1.6rem, 8vw, 2.6rem); }
    .kiosk-join { justify-self: center; width: min(60vw, 18rem); }
  }
  /* Phone landscape (short screen): song on the left, QR on the right, nothing scrolls off. */
  @media (orientation: landscape) and (max-height: 500px) {
    .kiosk { grid-template-columns: 1fr minmax(8rem, 34vh); gap: 2vw; padding: max(3vh, env(safe-area-inset-top, 0px)) max(3vw, env(safe-area-inset-right, 0px)) max(3vh, env(safe-area-inset-bottom, 0px)) max(3vw, env(safe-area-inset-left, 0px)); }
    .kiosk-now { display: grid; grid-template-columns: auto 1fr; column-gap: 2vw; align-items: center; }
    .kiosk-now img { grid-row: 1 / span 4; width: min(38vh, 24vw); }
    h1 { font-size: clamp(1.2rem, 5vh, 2rem); margin: 0; }
    h2 { font-size: clamp(1rem, 3.5vh, 1.4rem); }
    .kiosk-next { grid-column: 2; margin-top: 0.6rem; font-size: 0.9rem; max-height: 30vh; overflow: hidden; }
    .kiosk-join p { margin: 0.3rem 0; font-size: 0.85rem; }
  }
</style>
