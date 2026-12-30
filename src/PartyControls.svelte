<script lang="ts">
  import SharingSheet from "./SharingSheet.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import { confirmDialog } from "./lib/confirm.svelte";
  import { partyTool, errorText, trackLine, type PartyHostState, type PartySettings, type RoleSummary, type PauseControl } from "./lib/party";

  type State = RoleSummary & {
    partyId: string;
    revision: number;
    actor: string;
    host: string | null;
    hostControl: PauseControl;
    takeover: "ask" | "immediate";
    requestedByYou: boolean;
    members?: { id: string; name: string; connected: boolean }[];
    playback: Pick<PartyHostState, "nowPlaying" | "queue">;
    settings?: PartySettings;
    link?: PartyHostState["link"];
    output: { remote: boolean; target: string | null; otherQueue?: boolean };
    outputError?: string;
  };
  let { summary, children, external = false, name, integrated = false, owner = false, onchange }: {
    external?: boolean;
    name?: string;
    summary?: RoleSummary;
    children?: import("svelte").Snippet;
    integrated?: boolean;
    owner?: boolean;
    onchange?: (action: string, result: Pick<State, "partyId" | "revision">) => void;
  } = $props();
  let open = $state(false);
  let editing = $state(false);
  let dirty = $state(false);
  let busy = $state(false);
  let error = $state("");
  let view = $state<State>();
  let serial = 0;
  let partyId = "";

  async function refresh() {
    if (busy) return;
    const ticket = ++serial;
    try {
      const next = await partyTool<State>("party_control", { action: "state" });
      if (serial !== ticket) return;
      if (partyId && next.partyId !== partyId) { open = false; return; }
      partyId = next.partyId;
      if (!next.isHost) editing = false;
      view = next;
    } catch (failure) {
      if (serial === ticket) error = errorText(failure, "Could not read the party.");
    }
  }
  const hasRoles = $derived(!!summary);
  $effect(() => {
    if (!open || !hasRoles) return;
    void refresh();
    const timer = setInterval(() => void refresh(), 2500);
    return () => { clearInterval(timer); serial++; };
  });

  async function send(action: string, extra: Record<string, unknown> = {}) {
    if (!view || busy) return;
    busy = true;
    serial++;
    error = "";
    try {
      const result = await partyTool<State>("party_control", { action, partyId: view.partyId, revision: view.revision, ...extra });
      if (action === "end") open = false;
      onchange?.(action, result);
    } catch (failure) {
      error = errorText(failure, "The party changed. Try again.");
      if (action === "settings") throw failure;
    } finally {
      busy = false;
      if (open) await refresh();
    }
  }
  async function block(target: string, name: string) {
    if (await confirmDialog("They leave now and can’t rejoin from this browser. Their songs stay in the queue.", { title: `Block ${name}?`, confirmLabel: "Block", danger: true })) await send("block", { target });
  }
  async function useServer(entryId: string, clearQueue: boolean) {
    if (clearQueue && !await confirmDialog("The server has another queue. Its music stops and its songs are removed. Then the party plays there.", { title: "Clear the server’s queue?", confirmLabel: "Clear and move", danger: true })) return;
    await send("move", { target: "server", entryId, ...(clearQueue ? { clearQueue } : {}) });
  }
  async function end() {
    if (await confirmDialog("Everyone leaves. No playlist will be saved.", { title: "End the party?", confirmLabel: "End party", danger: true })) await send("end");
  }
  export function show() {
    partyId = "";
    view = undefined;
    error = "";
    editing = false;
    open = true;
  }
</script>

{#if !external}
  <button type="button" class="secondary" data-testid="party-controls-open" onclick={show}>
    {integrated ? "Party" : summary?.isHost ? "Host controls" : "Party roles"}{summary?.isHost && (summary.pending || summary.request) ? " · Request" : ""}
  </button>
{/if}
{#if open}
  <SharingSheet title={external ? "Party" : "Party roles"} onclose={() => open = false}>
    {#if name}<strong class="party-name">{name}</strong>{/if}
    {#if children}<div class="actions">{@render children()}</div>{/if}
    {#if error}<p role="alert">{error}</p>{/if}
    {#if view}
      {@const s = view}
      {@const now = s.playback.nowPlaying}
      <div class="roles">
        <div>Host · {s.hostName ?? "Nobody"}{s.isHost ? " (you)" : ""}</div>
        <div>Speaker · {s.speakerName ?? "Disconnected"}</div>
        {#if s.outputError}<p role="alert">{s.outputError}</p>{/if}
        {#if owner && s.output.remote && now}
          <button disabled={busy || !!s.output.target} onclick={() => useServer(now.entryId, s.output.otherQueue === true)}>
            {s.output.target ? "Waiting for the speaker…" : "Use server speakers"}
          </button>
        {/if}
        {#if owner && !s.isHost}
          <button disabled={busy} onclick={() => send("reclaim")}>Take back host</button>
        {:else if !s.isHost && (!s.host || s.hostControl === "everyone")}
          <button disabled={busy || !!s.request} onclick={() => send("request")}>{s.requestedByYou ? "Waiting for the host" : !s.host || s.takeover === "immediate" ? "Take over as host" : "Ask to be host"}</button>
        {/if}
        {#if s.isHost}
          {#if s.request}
            <p>{s.members?.find(m => m.id === s.request)?.name} wants to be host.</p>
            <div class="actions">
              <button disabled={busy} onclick={() => send("approve", { target: s.request })}>Approve</button>
              <button disabled={busy} onclick={() => send("refuse")}>Refuse</button>
            </div>
          {/if}
          {#if now && !integrated}
            <strong>{trackLine(now.track)}</strong>
            <div class="actions">
              <button disabled={busy} onclick={() => send("pause", { entryId: now.entryId, paused: !now.paused })}>{now.paused ? "Resume" : "Pause"}</button>
              <button disabled={busy} onclick={() => send("drop", { entryId: now.entryId })}>Skip</button>
            </div>
          {/if}
          {#if !integrated && s.playback.queue?.length}
            <details class="permission-group">
              <summary>Up next</summary>
              {#each s.playback.queue as row (row.entryId)}
                <div class="actions"><span>{trackLine(row.track)} · {row.addedBy ?? "Host"}</span>
                  <button disabled={busy} aria-label={`Remove ${trackLine(row.track)}`} onclick={() => send("drop", { entryId: row.entryId })}>Remove</button>
                </div>
              {/each}
            </details>
          {/if}
          <details class="permission-group">
            <summary>Hand over as host</summary>
            {#if !owner}<button disabled={busy} onclick={() => send("give", { target: "server" })}>Give back to server owner</button>{/if}
            {#each s.members ?? [] as member (member.id)}
              {#if member.id !== s.actor}
                <div class="actions"><span>{member.name}</span>
                  <button disabled={busy || !member.connected} aria-label={`Make ${member.name} host`} onclick={() => send("give", { target: member.id })}>Make host</button>
                  {#if !owner}<button disabled={busy} aria-label={`Block ${member.name}`} onclick={() => block(member.id, member.name)}>Block</button>{/if}
                </div>
              {/if}
            {/each}
          </details>
          {#if !owner && s.settings}
            <details class="permission-group">
              <summary>Party QR &amp; link</summary>
              {#if s.link?.qrSvg}<div class="qr">{@html s.link.qrSvg}</div>{/if}
              {s.link?.display} {s.link?.link ?? ""}
            </details>
            <button disabled={busy} onclick={() => editing = true}>Party permissions</button>
            <button class="danger" disabled={busy} onclick={end}>End party</button>
            {#if editing}
              <SharingSheet title="Party permissions" {dirty} onclose={() => editing = false}>
                <PartyPanel bind:dirty party={{ active: true, settings: s.settings }} saveRules={(settings) => send("settings", { settings })} onchange={() => {}} onclose={() => editing = false} />
              </SharingSheet>
            {/if}
          {/if}
        {/if}
      </div>
    {:else if summary && !error}
      <p role="status">Loading party…</p>
    {/if}
  </SharingSheet>
{/if}
<style>
  .party-name { display: block; overflow-wrap: anywhere; }
  .roles { display: grid; grid-template-columns: minmax(0, 1fr); gap: .6rem; overflow-wrap: anywhere; }
  .actions { display: flex; align-items: center; flex-wrap: wrap; gap: .4rem; margin-block: .35rem; }
  .actions span { flex: 1 1 8rem; }
  .qr :global(svg) { max-width: 100%; height: auto; }
  button, summary { min-height: 44px; white-space: normal; }
  button { overflow-wrap: anywhere; max-width: 100%; }
</style>
