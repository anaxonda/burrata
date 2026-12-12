<script lang="ts">
  import { fetchStatus, logoutBrowser, pairBrowser, type WebSession } from "./lib/http-transport";
  import { markPartyJoined, partyClientId, partyCodeFromHash, savePartyName, savedPartyName, wasInParty } from "./lib/party";

  let { onPaired, existingSession = null }: { existingSession?: WebSession | null; onPaired: (session: WebSession) => void } = $props();
  const hash = typeof location !== "undefined" ? location.hash : "";
  const partyCode = partyCodeFromHash(hash);
  let code = $state(
    typeof location !== "undefined" ? new URLSearchParams(hash.replace(/^#/, "")).get("pair") ?? "" : "",
  );
  let guestOpen = $state(false);
  let error = $state("");
  let busy = $state(false);
  let name = $state(savedPartyName());
  /** After a party session stopped: ended, or removed (the party is still on). */
  let partyNotice = $state("");

  async function submit(input: { code?: string; guest?: boolean }) {
    busy = true;
    error = "";
    try {
      const session = await pairBrowser({ ...input, name: navigator.platform || "Browser" });
      // Drop the one-time code from the address bar.
      history.replaceState(null, "", location.pathname + location.search);
      onPaired(session);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "Pairing failed.";
    } finally {
      busy = false;
    }
  }

  /** Join a party with the display name this guest chose (kept in this browser). */
  async function joinParty() {
    if (!partyCode) return;
    busy = true;
    error = "";
    try {
      savePartyName(name);
      const session = await pairBrowser({ code: partyCode, name: name.trim(), client: partyClientId() });
      markPartyJoined(true);
      history.replaceState(null, "", location.pathname + location.search);
      onPaired(session);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "Could not join the party.";
    } finally {
      busy = false;
    }
  }

  $effect(() => {
    void fetchStatus()
      .then((status) => {
        guestOpen = status.guestOpen;
        if (!partyCode && wasInParty()) {
          partyNotice = status.party ? "You are no longer in this party. Ask the host for the link again." : "The party has ended";
        }
      })
      .catch(() => {});
    if (partyCode) {
      if (!existingSession && savedPartyName()) void joinParty();
    } else if (code) void submit({ code });
  });
</script>

{#if partyCode}
  <main class="pair-browser" data-testid="party-join">
    <h1>Join the party</h1>
    {#if existingSession}
      <p>Joining will replace your {existingSession.role} session in this browser. You may need to pair again later.</p>
      <button type="button" disabled={busy} onclick={() => {
        history.replaceState(null, "", location.pathname + location.search);
        if (existingSession) onPaired(existingSession);
      }}>Keep current session</button>
    {/if}
    <p>Pick a name. Everyone sees it next to the tracks you add.</p>
    <form onsubmit={(event) => { event.preventDefault(); void joinParty(); }}>
      <label>
        Your name
        <input bind:value={name} autocomplete="nickname" maxlength="24" placeholder="Name" data-testid="party-name" />
      </label>
      <button type="submit" disabled={busy || !name.trim()}>Join</button>
    </form>
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{:else if partyNotice}
  <main class="pair-browser" data-testid="party-notice">
    <h1 role="status">{partyNotice}</h1>
    <button type="button" onclick={() => { markPartyJoined(false); partyNotice = ""; }}>Close</button>
  </main>
{:else}
  <main class="pair-browser">
    <h1>Pair this browser</h1>
    <p>Run <code>burrata-daemon pair</code> on the server, then scan the QR code or type the code it prints.</p>
    <form onsubmit={(event) => { event.preventDefault(); void submit({ code }); }}>
      <label>
        Pairing or guest code
        <input bind:value={code} autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="12" placeholder="ABCD-EFGH" />
      </label>
      <button type="submit" disabled={busy || !code.trim()}>Pair</button>
    </form>
    {#if guestOpen}
      <p>This server lets anyone on the network join as a guest.</p>
      <button type="button" disabled={busy} onclick={() => submit({ guest: true })}>Continue as guest</button>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{/if}

<style>
  .pair-browser { max-width: 28rem; margin: 10vh auto; padding: 1.5rem; display: grid; gap: 1rem; }
  input { font-size: 1.25rem; letter-spacing: 0.15em; text-transform: uppercase; }
  [data-testid="party-join"] input { text-transform: none; letter-spacing: normal; }
</style>
