<script lang="ts">
  import { fetchStatus, logoutBrowser, pairBrowser, type WebSession } from "./lib/http-transport";
  import { deviceNameFromUserAgent } from "./lib/device-name";
  import { markPartyJoined, partyClientId, partyCodeFromHash, savePartyName, savedPartyName, wasInParty, forgetLastParty, lastParty, partyPlaylistText } from "./lib/party";

  let { onPaired, existingSession = null }: { existingSession?: WebSession | null; onPaired: (session: WebSession) => void } = $props();
  const hash = typeof location !== "undefined" ? location.hash : "";
  const partyCode = partyCodeFromHash(hash);
  const guestEntry = hash === "#guest";
  let guestEntryOpen = $state(false);
  let guestEntryRequiresCode = $state(false);
  /** A scanned link carries the code (and the certificate fingerprint apps pin) in the address. */
  const linkCode = typeof location !== "undefined" ? new URLSearchParams(hash.replace(/^#/, "")).get("pair") ?? "" : "";
  let code = $state(linkCode);
  const CODE_DIGITS = 8;
  let guestOpen = $state(false);
  let error = $state("");
  let busy = $state(false);
  /** This browser's name in the owner's device list: prefilled from the user agent, editable before pairing. */
  let deviceName = $state(deviceNameFromUserAgent(typeof navigator !== "undefined" ? navigator.userAgent : "", typeof navigator !== "undefined" ? navigator.platform : ""));
  let name = $state(savedPartyName());
  /** After a party session stopped: ended, or removed (the party is still on). */
  let partyNotice = $state("");
  const saved = $derived(partyNotice ? lastParty() : null);
  /** The server signed this guest out when the party ended, so the saved list leaves as a file from this browser. */
  function savePlaylist(): void {
    if (!saved) return;
    const url = URL.createObjectURL(new Blob([partyPlaylistText(saved)], { type: "audio/x-mpegurl" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = `${saved.name} ${saved.date}.m3u8`.replace(/[\\/:*?"<>|]/g, "_");
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  async function submit(input: { code?: string; guest?: boolean; guest_entry?: boolean }) {
    busy = true;
    error = "";
    try {
      const session = await pairBrowser({ ...input, name: deviceName.trim() || "Browser" });
      // Drop the one-time code from the address bar.
      history.replaceState(null, "", location.pathname + location.search);
      onPaired(session);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "Pairing failed.";
      // Ready for another try: clear a mistyped number.
      if (/^\d+$/.test(input.code ?? "")) code = "";
    } finally {
      busy = false;
    }
  }

  /** Typed codes are numbers only; the eighth digit pairs, nothing else to press. */
  function typeCode(input: HTMLInputElement) {
    const digits = input.value.replace(/\D/g, "").slice(0, CODE_DIGITS);
    code = digits;
    input.value = digits;
    if (digits.length === CODE_DIGITS && !busy) void submit({ code: digits });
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
        guestEntryOpen = status.guestEntryOpen === true;
        guestEntryRequiresCode = status.guestEntryRequiresCode === true;
        if (!guestEntry && !partyCode && wasInParty()) {
          partyNotice = status.party ? "You are no longer in this party. Ask the host for the link again." : "The party has ended";
        }
      })
      .catch(() => {});
    if (partyCode) {
      if (!existingSession && savedPartyName()) void joinParty();
    } else if (linkCode) void submit({ code: linkCode });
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
{:else if guestEntry}
  <main class="pair-browser" data-testid="guest-join">
    <h1>Listen as a guest</h1>
    {#if existingSession}
      <p>Joining replaces your paired session in this browser.</p>
      <button type="button" onclick={() => {
        history.replaceState(null, "", location.pathname + location.search);
        if (existingSession) onPaired(existingSession);
      }}>Keep current session</button>
    {/if}
    {#if guestEntryOpen}
      <form onsubmit={(event) => { event.preventDefault(); void submit({ guest_entry: true, ...(guestEntryRequiresCode ? { code } : {}) }); }}>
        {#if guestEntryRequiresCode}
          <label>Guest code <input bind:value={code} autocomplete="one-time-code" required maxlength="16" /></label>
        {/if}
        <button type="submit" disabled={busy}>Continue as guest</button>
      </form>
    {:else}
      <p>Guest sharing is closed. Ask your host to open it.</p>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{:else if partyNotice}
  <main class="pair-browser" data-testid="party-notice">
    <h1 role="status">{partyNotice}</h1>
    {#if saved}<button type="button" data-testid="party-save-playlist" onclick={savePlaylist}>Save this party's playlist</button>{/if}
    <button type="button" onclick={() => { markPartyJoined(false); forgetLastParty(); partyNotice = ""; }}>Close</button>
  </main>
{:else}
  <main class="pair-browser">
    <h1>Pair this browser</h1>
    <p>Scan the QR code, or type the number shown in Burrata under Settings, Devices and Sharing, Add a device. It pairs as soon as the last digit is in.</p>
    <label>
      Pairing code
      <input
        value={code}
        oninput={(event) => typeCode(event.currentTarget)}
        inputmode="numeric"
        pattern="[0-9]*"
        autocomplete="one-time-code"
        spellcheck="false"
        maxlength="12"
        disabled={busy}
        placeholder="12345678"
        data-testid="pair-code"
      />
    </label>
    <label class="pair-name">
      Name this device
      <input bind:value={deviceName} maxlength="32" autocomplete="off" spellcheck="false" disabled={busy} data-testid="pair-device-name" />
      <small>Shown in your list of devices; you can rename it there.</small>
    </label>
    {#if guestOpen}
      <p>This server lets anyone on the network join as a guest.</p>
      <button type="button" disabled={busy} onclick={() => submit({ guest: true })}>Continue as guest</button>
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{/if}

<style>
  .pair-browser { max-width: 28rem; margin: 10vh auto; padding: 1.5rem; display: grid; gap: 1rem; }
  input { font-size: 1.5rem; letter-spacing: 0.15em; }
  .pair-name input { font-size: 1rem; letter-spacing: normal; }
  [data-testid="party-join"] input { text-transform: none; letter-spacing: normal; }
</style>
