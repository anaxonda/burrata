<script lang="ts">
  import { errorText, partyTool, skipText, type PartyHostState, type PartySettings, type SkipMode } from "./lib/party";

  let { party, onchange }: { party: PartyHostState; onchange: (next: PartyHostState) => void } = $props();
  let error = $state("");

  async function run(tool: string, args: Record<string, unknown>): Promise<void> {
    error = "";
    try {
      await partyTool(tool, args);
      onchange(await partyTool<PartyHostState>("get_party"));
    } catch (failure) {
      error = errorText(failure, "That did not work.");
    }
  }

  const setting = (patch: Partial<PartySettings>) => run("set_party_settings", patch as Record<string, unknown>);
  const number = (event: Event) => Number((event.currentTarget as HTMLInputElement).value);
</script>

<div class="party-panel" data-testid="party-panel">
  <label><input type="checkbox" checked={party.settings.shareLibrary} onchange={(e) => void setting({ shareLibrary: e.currentTarget.checked })} /> Let guests search your library</label>
  {#if !party.settings.shareLibrary}<p class="party-hint">Guests can still search online.</p>{/if}
  <label><input type="checkbox" checked={party.settings.allowPlayNext} onchange={(e) => void setting({ allowPlayNext: e.currentTarget.checked })} /> Let guests add a song to play next</label>
  <label>
    How guests skip songs
    <select value={party.settings.skipMode} onchange={(e) => void setting({ skipMode: e.currentTarget.value as SkipMode })}>
      <option value="off">Guests can’t skip</option>
      <option value="vote">Vote to skip</option>
      <option value="direct">Skip without voting</option>
    </select>
  </label>
  {#if party.settings.skipMode === "vote"}
    <label>
      Votes needed
      <input type="number" min="1" max="100" placeholder="majority" value={party.settings.voteThreshold ?? ""}
        onchange={(e) => void setting({ voteThreshold: e.currentTarget.value === "" ? null : number(e) })} />
    </label>
  {/if}
  <label>Max queued songs per guest <input type="number" min="1" max="50" value={party.settings.queueLimit} onchange={(e) => void setting({ queueLimit: number(e) })} /></label>
  <label><input type="checkbox" checked={party.settings.explicitFilter} onchange={(e) => void setting({ explicitFilter: e.currentTarget.checked })} /> Block explicit tracks (best effort)</label>

  {#if party.active}
  <h4>Party guests ({party.guests?.length ?? 0})</h4>
  <ul class="party-guests">
    {#each party.guests ?? [] as guest (guest.id)}
      <li class:connected={guest.connected}>
        <span class="dot"></span>{guest.name}<small>{guest.pending} queued</small>
        <button type="button" onclick={() => void run("party_block_guest", { guestId: guest.id, removeQueued: true })}>Block</button>
      </li>
    {:else}
      <li class="none">Nobody has joined yet</li>
    {/each}
  </ul>

  {#if party.skip && party.skip.mode === "vote"}<p class="party-votes" data-testid="party-host-votes">{skipText(party.skip)}</p>{/if}
  {/if}
  {#if error}<p class="party-error" role="alert">{error}</p>{/if}
</div>

<style>
  .party-panel { display: grid; justify-items: start; gap: 0.5rem; font-size: 0.9rem; }
  .party-hint { margin: 0; color: var(--muted); }
  .party-panel h4 { margin: 0.5rem 0 0.1rem; font-size: 0.8rem; }
  .party-panel label { display: flex; flex-direction: row; align-items: center; justify-content: flex-start; gap: 0.5rem; margin: 0; text-align: left; }
  .party-panel label input[type="checkbox"] { flex: none; }
  .party-panel label input[type="number"] { width: 4.5rem; }
  ul { list-style: none; margin: 0; padding: 0; max-height: 8rem; overflow: auto; }
  li { display: flex; align-items: center; gap: 0.4rem; padding: 0.1rem 0; }
  li small { margin-left: auto; opacity: 0.65; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: #666; }
  .connected .dot { background: #e879f9; }
  .none { opacity: 0.6; }
  .party-votes { margin: 0.3rem 0 0; opacity: 0.7; }
  .party-error { color: #ff8a80; margin: 0; }
</style>
