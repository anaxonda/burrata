<script lang="ts">
  import { fetchStatus, logoutBrowser, pairBrowser, type WebSession } from "./lib/http-transport";

  let { onPaired }: { onPaired: (session: WebSession) => void } = $props();
  let code = $state(
    typeof location !== "undefined" ? new URLSearchParams(location.hash.replace(/^#/, "")).get("pair") ?? "" : "",
  );
  let guestOpen = $state(false);
  let error = $state("");
  let busy = $state(false);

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

  $effect(() => {
    void fetchStatus().then((status) => (guestOpen = status.guestOpen)).catch(() => {});
    if (code) void submit({ code });
  });
</script>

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

<style>
  .pair-browser { max-width: 28rem; margin: 10vh auto; padding: 1.5rem; display: grid; gap: 1rem; }
  input { font-size: 1.25rem; letter-spacing: 0.15em; text-transform: uppercase; }
</style>
