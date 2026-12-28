<script lang="ts">
  import "./guest-tokens.css";
  import { fetchStatus, logoutBrowser, pairBrowser, WebCallError, type WebSession } from "./lib/http-transport";
  import { deviceNameFromUserAgent } from "./lib/device-name";
  import { saveTextFile } from "./lib/save-text-file";
  import { useGuestManifest } from "./lib/install-app";
  import { markPartyJoined, partyClientId, partyCodeFromHash, savePartyName, savedPartyName, wasInParty, forgetLastParty, lastParty, partyPlaylistText } from "./lib/party";

  let { onPaired, existingSession = null }: { existingSession?: WebSession | null; onPaired: (session: WebSession) => void } = $props();
  const hash = typeof location !== "undefined" ? location.hash : "";
  let partyCode = $state(partyCodeFromHash(hash));
  /** A party is on: whoever opens the address without its link may type the code. */
  let partyOn = $state(false);
  /** A code typed by hand, instead of a scanned link or after the link's code was refused. */
  let typedPartyCode = $state("");
  let linkRefused = $state(false);
  /** The LAN guest listener (reported by status) shows the guest page even when the address lost its `#guest`. */
  let lanGuest = $state(false);
  let statusReady = $state(false);
  const guestEntry = $derived(hash === "#guest" || lanGuest);
  $effect(() => { if (guestEntry) useGuestManifest(); });
  let guestEntryOpen = $state(false);
  let guestEntryRequiresCode = $state(false);
  /** The bare guest address during a party, with guest sharing closed: the party is the only way in. */
  const barePartyOnly = $derived(partyOn && !guestEntryOpen && hash !== "#guest");
  /** Why the guest form changed under the guest: the host changed the code or closed/reopened entry. */
  let guestNotice = $state("");
  const STATUS_REFRESH_MS = 10_000;
  /** A scanned link carries the code (and the certificate fingerprint apps pin) in the address. */
  const linkCode = typeof location !== "undefined" ? new URLSearchParams(hash.replace(/^#/, "")).get("pair") ?? "" : "";
  let code = $state(linkCode);
  const CODE_DIGITS = 8;
  let guestOpen = $state(false);
  let error = $state((() => { try { const why = sessionStorage.getItem("burrata.guest.endedReason") ?? ""; sessionStorage.removeItem("burrata.guest.endedReason"); sessionStorage.removeItem("burrata.guest.active"); return why; } catch { return ""; } })());
  let busy = $state(false);
  /** This browser's name in the owner's device list: prefilled from the user agent, editable before pairing. */
  let deviceName = $state(deviceNameFromUserAgent(typeof navigator !== "undefined" ? navigator.userAgent : "", typeof navigator !== "undefined" ? navigator.platform : ""));
  let name = $state(savedPartyName());
  /** After a party session stopped: ended, or removed (the party is still on). */
  let partyNotice = $state("");
  const saved = $derived(partyNotice ? lastParty() : null);
  /** The server signed this guest out when the party ended, so the saved list leaves as a file from this browser. */
  let saveError = $state("");
  async function savePlaylist(): Promise<void> {
    if (!saved) return;
    saveError = "";
    try {
      await saveTextFile(`${saved.name} ${saved.date}.m3u8`.replace(/[\\/:*?"<>|]/g, "_"), partyPlaylistText(saved), "audio/x-mpegurl");
    } catch (failure) { saveError = failure instanceof Error ? failure.message : String(failure); }
  }

  async function submit(input: { code?: string; guest?: boolean; guest_entry?: boolean }, guestForm = false) {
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
      if (guestForm && failure instanceof WebCallError && failure.code === "INVALID_CODE") {
        // The host may have changed or removed the code: look again before asking.
        await refreshStatus();
        if (!guestEntryOpen) error = "Guest sharing is closed. Ask your host to open it.";
        else if (guestEntryRequiresCode) {
          error = "";
          guestNotice = "That code did not work. The host changed the guest code — ask for the new one.";
          code = "";
        } else {
          error = "";
          guestNotice = "The host no longer asks for a code. Press Continue as guest.";
        }
      }
    } finally {
      busy = false;
    }
  }

  /** Re-read the host's guest policy; says so when it changed since the form was drawn. */
  async function refreshStatus(): Promise<boolean> {
    try {
      const status = await fetchStatus();
      const wasReady = statusReady;
      const before = { open: guestEntryOpen, required: guestEntryRequiresCode };
      lanGuest = status.lanGuest === true;
      guestOpen = status.guestOpen;
      guestEntryOpen = status.guestEntryOpen === true;
      guestEntryRequiresCode = status.guestEntryRequiresCode === true;
      statusReady = true;
      if (wasReady && guestEntry) {
        if (before.open && !guestEntryOpen) guestNotice = "Guest sharing was closed by the host.";
        else if (!before.open && guestEntryOpen) guestNotice = guestEntryRequiresCode ? "Guest sharing is open again. Ask the host for the guest code." : "Guest sharing is open again.";
        else if (guestEntryOpen && before.required !== guestEntryRequiresCode) {
          guestNotice = guestEntryRequiresCode ? "The host now asks for a guest code. Ask for it." : "The host no longer asks for a code.";
        }
      }
      // A code typed for rules that no longer apply must not stay in the field.
      if (guestEntry && !guestEntryRequiresCode) code = "";
      partyOn = status.party === true;
      if (partyCode ? status.party === false : hash !== "#guest" && wasInParty()) {
        partyNotice = status.party ? "You are no longer in this party. Ask the host for the link again." : "The party has ended";
      }
      return true;
    } catch {
      return false;
    }
  }

  /** Join as a guest on the host's current rules, not the ones the page was drawn with. */
  async function submitGuest() {
    guestNotice = "";
    busy = true;
    error = "";
    const typed = code;
    await refreshStatus();
    busy = false;
    if (!guestEntryOpen) return;
    if (guestEntryRequiresCode && !typed.trim()) {
      if (!guestNotice) guestNotice = "Enter the guest code from the host.";
      return;
    }
    const notice = guestNotice;
    await submit({ guest_entry: true, ...(guestEntryRequiresCode ? { code: typed } : {}) }, true);
    if (error && !guestNotice) guestNotice = notice;
  }

  /** Typed codes are numbers only; the eighth digit pairs, nothing else to press. */
  function typeCode(input: HTMLInputElement) {
    const digits = input.value.replace(/\D/g, "").slice(0, CODE_DIGITS);
    code = digits;
    input.value = digits;
    if (digits.length === CODE_DIGITS && !busy) void submit({ code: digits });
  }

  /** Join a party with the display name this guest chose (kept in this browser). */
  async function joinParty(code = partyCode) {
    if (!code) return;
    busy = true;
    error = "";
    try {
      savePartyName(name);
      const session = await pairBrowser({ code, name: name.trim(), client: partyClientId() });
      markPartyJoined(true);
      history.replaceState(null, "", location.pathname + location.search);
      onPaired(session);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "Could not join the party.";
      if (failure instanceof WebCallError && failure.code === "INVALID_CODE") linkRefused = true;
      // Removed by the host, or the party ended just now: say so with the offer to keep the playlist.
      if (failure instanceof WebCallError && ["PERMISSION_DENIED", "NOT_FOUND"].includes(failure.code)) { partyNotice = error; error = ""; }
      else await refreshStatus();
    } finally {
      busy = false;
    }
  }

  function closeNotice() {
    markPartyJoined(false);
    forgetLastParty();
    partyNotice = "";
    if (partyCode) {
      partyCode = null;
      history.replaceState(null, "", location.pathname + location.search);
      if (existingSession) onPaired(existingSession);
    }
  }

  $effect(() => {
    void refreshStatus().then((ok) => { if (!ok) statusReady = true; });
    const refresh = () => { if (!document.hidden && !busy) void refreshStatus(); };
    const timer = setInterval(refresh, STATUS_REFRESH_MS);
    window.addEventListener("focus", refresh);
    document.addEventListener("visibilitychange", refresh);
    if (partyCodeFromHash(hash)) {
      if (!existingSession && savedPartyName()) void joinParty();
    } else if (linkCode) void submit({ code: linkCode });
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", refresh);
      document.removeEventListener("visibilitychange", refresh);
    };
  });
</script>

{#snippet partyNotices()}
  <main class="pair-browser" data-testid="party-notice">
    <h1 role="status">{partyNotice}</h1>
    {#if saved}<button type="button" data-testid="party-save-playlist" onclick={() => void savePlaylist()}>Save this party's playlist</button>{/if}
    {#if saveError}<p role="alert">{saveError}</p>{/if}
    <button type="button" onclick={closeNotice}>Close</button>
  </main>
{/snippet}

{#snippet partyFields()}
  <label>
    Party code
    <input bind:value={typedPartyCode} autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="16" data-testid="party-code" />
  </label>
{/snippet}

{#snippet partyName()}
  <label>
    Your name
    <input bind:value={name} autocomplete="nickname" maxlength="24" placeholder="Name" data-testid="party-name" />
  </label>
{/snippet}

{#snippet typedParty()}
  <form class="party-typed" data-testid="party-code-form" onsubmit={(event) => { event.preventDefault(); void joinParty(typedPartyCode.trim()); }}>
    {@render partyFields()}
    {@render partyName()}
    <button type="submit" class="primary" disabled={busy || !typedPartyCode.trim() || !name.trim()}>Join the party</button>
  </form>
{/snippet}

{#if partyNotice}
  {@render partyNotices()}
{:else if partyCode}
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
    <form onsubmit={(event) => { event.preventDefault(); void joinParty(linkRefused ? typedPartyCode.trim() : partyCode); }}>
      {#if linkRefused}{@render partyFields()}{/if}
      {@render partyName()}
      <button type="submit" disabled={busy || !name.trim() || (linkRefused && !typedPartyCode.trim())}>Join</button>
    </form>
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{:else if guestEntry}
  <main class="pair-browser" data-testid="guest-join">
    {#if barePartyOnly}
      <h1>Join the party</h1>
      <p>Enter the code from the party screen, or scan its QR code.</p>
    {:else}<h1>Listen as a guest</h1>{/if}
    {#if existingSession}
      <p>Joining replaces your paired session in this browser.</p>
      <button type="button" onclick={() => {
        history.replaceState(null, "", location.pathname + location.search);
        if (existingSession) onPaired(existingSession);
      }}>Keep current session</button>
    {/if}
    {#if guestEntryOpen}
      <form onsubmit={(event) => { event.preventDefault(); void submitGuest(); }}>
        {#if guestEntryRequiresCode}
          <label>Guest code <input bind:value={code} autocomplete="one-time-code" autocapitalize="characters" spellcheck="false" maxlength="16" data-testid="guest-code" /></label>
        {/if}
        <button type="submit" class="primary" disabled={busy}>Continue as guest</button>
      </form>
    {:else if statusReady && !barePartyOnly}
      <p>Guest sharing is closed. Ask your host to open it.</p>
    {/if}
    {#if guestNotice}<p role="status" data-testid="guest-notice">{guestNotice}</p>{/if}
    {#if partyOn && hash !== "#guest"}
      {#if !barePartyOnly}<h2>Join the party</h2>{/if}
      {@render typedParty()}
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{:else if !statusReady && !linkCode}
  <main class="pair-browser" aria-busy="true"></main>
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
      <button type="button" class="primary" disabled={busy} onclick={() => submit({ guest: true })}>Continue as guest</button>
    {/if}
    {#if partyOn}
      <h2>Join the party</h2>
      {@render typedParty()}
    {/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </main>
{/if}

<style>
  .pair-browser { --button-min-height: 40px; }
  /* The one column and the fields may shrink below an input's natural width, so narrow phones never overflow. */
  .pair-browser { max-width: 28rem; margin: 10vh auto; padding: 1.5rem; display: grid; grid-template-columns: minmax(0, 1fr); gap: 1rem; }
  label { min-width: 0; }
  input { font-size: 1.5rem; letter-spacing: 0.15em; min-width: 0; max-width: 100%; }
  .pair-name input { font-size: 1rem; letter-spacing: normal; }
  .party-typed { display: grid; grid-template-columns: minmax(0, 1fr); gap: 1rem; }
  h2 { margin: 0; font-size: 1.1rem; }
  [data-testid="party-code"] { text-transform: uppercase; }
  [data-testid="party-name"] { text-transform: none; letter-spacing: normal; }
</style>
