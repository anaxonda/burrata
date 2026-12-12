<script lang="ts">
  import { errorText, partyTool, skipText, trackLine, type PartyHostState, type PartySettings, type SkipMode } from "./lib/party";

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
  <h4>Party settings</h4>
  <label><input type="checkbox" checked={party.settings.allowPlayNext} onchange={(e) => void setting({ allowPlayNext: e.currentTarget.checked })} /> Guests can play next</label>
  <label>
    Skipping
    <select value={party.settings.skipMode} onchange={(e) => void setting({ skipMode: e.currentTarget.value as SkipMode })}>
      <option value="off">Off</option>
      <option value="vote">Vote</option>
      <option value="direct">Direct</option>
    </select>
  </label>
  {#if party.settings.skipMode === "vote"}
    <label>
      Votes needed
      <input type="number" min="1" max="100" placeholder="majority" value={party.settings.voteThreshold ?? ""}
        onchange={(e) => void setting({ voteThreshold: e.currentTarget.value === "" ? null : number(e) })} />
    </label>
  {/if}
  <label>Tracks per guest <input type="number" min="1" max="50" value={party.settings.queueLimit} onchange={(e) => void setting({ queueLimit: number(e) })} /></label>
  <label>Seconds between adds <input type="number" min="0" max="3600" value={party.settings.rateLimitSeconds} onchange={(e) => void setting({ rateLimitSeconds: number(e) })} /></label>
  <label><input type="checkbox" checked={party.settings.explicitFilter} onchange={(e) => void setting({ explicitFilter: e.currentTarget.checked })} /> Block explicit tracks (best effort)</label>

  <h4>Guests ({party.guests?.length ?? 0})</h4>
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

  <h4>Queue{#if party.skip && party.skip.mode === "vote"} <small data-testid="party-host-votes">{skipText(party.skip)}</small>{/if}</h4>
  <ul class="party-queue">
    {#each party.queue ?? [] as item (item.entryId)}
      <li>
        <span class="line">{trackLine(item.track)}</span>
        {#if item.addedBy}<small>by {item.addedBy}</small>{/if}
        <button type="button" aria-label="Remove {item.track.title ?? 'track'}" onclick={() => void run("party_remove_queue_item", { entryId: item.entryId })}>Remove</button>
      </li>
    {:else}
      <li class="none">The queue is empty</li>
    {/each}
  </ul>
  {#if error}<p class="party-error" role="alert">{error}</p>{/if}
</div>

<style>
  .party-panel { display: grid; gap: 0.35rem; font-size: 0.8rem; }
  .party-panel h4 { margin: 0.5rem 0 0.1rem; font-size: 0.8rem; }
  label { display: flex; align-items: center; gap: 0.4rem; }
  label input[type="number"] { width: 4.5rem; }
  ul { list-style: none; margin: 0; padding: 0; max-height: 8rem; overflow: auto; }
  li { display: flex; align-items: center; gap: 0.4rem; padding: 0.1rem 0; }
  li small { margin-left: auto; opacity: 0.65; }
  .line { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: #666; }
  .connected .dot { background: #e879f9; }
  .none { opacity: 0.6; }
  .party-error { color: #ff8a80; margin: 0; }
</style>
