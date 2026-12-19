<script lang="ts">
  import { errorText, partyTool, skipText, type PartyHostState, type PartySettings, type PauseControl, type SkipMode } from "./lib/party";

  let { party, onchange, onclose }: { party: PartyHostState; onclose: () => void; onchange: (next: PartyHostState) => void } = $props();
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

  // Polls can update guest activity while the owner edits. Only send the changed fields.
  let patch = $state<Partial<PartySettings>>({});
  let saving = $state(false);
  const settings = $derived({ ...party.settings, ...patch });
  const invalid = $derived(!Number.isInteger(settings.queueLimit) || settings.queueLimit < 1 || settings.queueLimit > 50 ||
    (settings.voteThreshold != null && (!Number.isInteger(settings.voteThreshold) || settings.voteThreshold < 1 || settings.voteThreshold > 100)));
  async function save() {
    if (saving || invalid) return;
    error = "";
    saving = true;
    try {
      const updated = await partyTool<PartyHostState>("set_party_settings", patch);
      onchange(updated);
      onclose();
    } catch (failure) { error = errorText(failure, "Could not save Party permissions."); }
    finally { saving = false; }
  }
</script>

<div class="party-panel" data-testid="party-panel">
  <p class="party-hint">Guests see what’s playing, search online and add songs. To let guests start a Party, use Guest permissions.</p>
  <fieldset disabled={saving}>
    <details class="permission-group">
      <summary><span>Search<small>{settings.shareLibrary ? "Online and your library" : "Online only"}</small></span></summary>
      <label>Share my library with guests<input type="checkbox" role="switch" data-testid="party-share-library" checked={settings.shareLibrary} onchange={(e) => (patch.shareLibrary = e.currentTarget.checked)} /></label>
      <p class="party-hint">Off: guests search online catalogs only. On: they can also browse and add from your library.</p>
    </details>
    <details class="permission-group">
      <summary><span>Pause and resume<small>{settings.pauseControl === "everyone" ? "Everyone" : "Host only"}</small></span></summary>
      <label>Who can pause
        <select data-testid="party-pause-control" value={settings.pauseControl ?? "host"} onchange={(e) => (patch.pauseControl = e.currentTarget.value as PauseControl)}>
          <option value="host">Only the host</option>
          <option value="everyone">Everyone in the party</option>
        </select>
      </label>
      <p class="party-hint">Guests can pause or resume at most every few seconds, and the party screen shows who paused.</p>
    </details>
    <details class="permission-group">
      <summary><span>Queue<small>Play next · {settings.allowPlayNext ? "On" : "Off"} / {settings.queueLimit} pending per guest</small></span></summary>
      <label>Let guests play a song next<input type="checkbox" checked={settings.allowPlayNext} onchange={(e) => (patch.allowPlayNext = e.currentTarget.checked)} /></label>
      <label>Max queued songs per guest <input type="number" min="1" max="50" value={settings.queueLimit} oninput={(e) => (patch.queueLimit = Number(e.currentTarget.value))} /></label>
    </details>
    <details class="permission-group">
      <summary><span>Skipping<small>{settings.skipMode === "vote" ? "Vote · " + (settings.voteThreshold ?? "Majority") : settings.skipMode === "direct" ? "Skip without voting" : "Host only"}</small></span></summary>
      <label>Skip songs
        <select value={settings.skipMode} onchange={(e) => (patch.skipMode = e.currentTarget.value as SkipMode)}>
          <option value="off">Guests can’t skip</option>
          <option value="vote">Vote to skip</option>
          <option value="direct">Skip without voting</option>
        </select>
      </label>
      {#if settings.skipMode === "vote"}
        <label>Votes needed
          <input type="number" min="1" max="100" placeholder="majority" value={settings.voteThreshold ?? ""}
            oninput={(e) => (patch.voteThreshold = e.currentTarget.value === "" ? null : Number(e.currentTarget.value))} />
        </label>
      {/if}
    </details>
    <details class="permission-group">
      <summary><span>Explicit tracks<small>Filter · {settings.explicitFilter ? "On" : "Off"}</small></span></summary>
      <label>Block explicit tracks (best effort)<input type="checkbox" checked={settings.explicitFilter} onchange={(e) => (patch.explicitFilter = e.currentTarget.checked)} /></label>
    </details>
    <details class="permission-group">
      <summary><span>Party name<small>{settings.hostName || party.partyName || "This device’s name"}</small></span></summary>
      <label>Party name<input type="text" maxlength="40" data-testid="party-host-name" placeholder={party.partyName ?? "Your device's name"} value={settings.hostName ?? ""} oninput={(e) => (patch.hostName = e.currentTarget.value)} /></label>
      <p class="party-hint">Leave blank to use this device’s name.</p>
    </details>
  </fieldset>

  {#if party.active}
  <details class="permission-group">
    <summary><span>Party guests<small>{party.guests?.length ?? 0} joined</small></span></summary>
  <ul class="party-guests">
    {#each party.guests ?? [] as guest (guest.id)}
      <li class:connected={guest.connected}>
        <span class="dot"></span>{guest.name}<small>{guest.pending} queued</small>
        <button type="button" onclick={() => void run("party_block_guest", { guestId: guest.id, removeQueued: true })}>Block</button>
      </li>
    {:else}
      <li class="none">Nobody has joined yet</li>
    {/each}
  </ul></details>

  {#if party.skip && party.skip.mode === "vote"}<p class="party-votes" data-testid="party-host-votes">{skipText(party.skip)}</p>{/if}
  {/if}
  {#if error}<p class="party-error" role="alert">{error}</p>{/if}
  <div class="actions">
    {#if invalid}<small>Use 1–50 songs and 1–100 votes.</small>
    {:else if party.active && Object.keys(patch).length}<small>Applies to this Party.</small>{/if}
    <button type="button" class="secondary" onclick={onclose}>Cancel</button>
    <button type="button" class="primary" data-testid="party-save" disabled={saving || invalid || !Object.keys(patch).length} onclick={() => void save()}>Save</button>
  </div>
</div>

<style>
  .party-panel { min-width: 0; font-size: 0.9rem; }
  fieldset { padding: 0; border: 0; margin: 0; min-width: 0; }
  .party-hint { margin: 0 0 0.6rem; color: var(--muted); }
  .actions { display: flex; position: sticky; bottom: 0; align-items: center; justify-content: flex-end; gap: 0.5rem; flex-wrap: wrap; border-top: 1px solid var(--line); padding: 0.75rem 1rem; margin: 0 -1rem -1rem; background: var(--surface); }
  .actions small { margin-right: auto; color: var(--muted); }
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
