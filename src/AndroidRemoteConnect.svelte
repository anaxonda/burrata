<script lang="ts">
  import { call } from "./lib/api";
  import { connectRemote, scanAvailable, scanPairingQr } from "./lib/android-app";
  import { pairLink } from "./lib/pairing-code";
  import PairCodeField from "./PairCodeField.svelte";

  let link = $state("");
  let error = $state("");
  let busy = $state(false);

  function connect(): void {
    error = connectRemote(link);
    if (!error) link = "";
  }

  /** The camera is the quick way: the code carries the address and the certificate to pin. */
  async function scan(): Promise<void> {
    busy = true;
    error = "";
    try {
      const text = await scanPairingQr();
      if (text) error = connectRemote(text);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "Could not scan.";
    } finally {
      busy = false;
    }
  }

  /** A typed number: find the device showing it on this network, then the same pinned pairing as a link. */
  async function byNumber(code: string): Promise<void> {
    busy = true;
    error = "";
    try {
      // The shared Rust discovery (the app embeds the core): the host that proves it knows the number, and its certificate.
      const found = await call<{ addresses: string[]; fingerprint: string }>("discover_pairing_host", { code });
      error = connectRemote(pairLink(found.addresses[0] ?? "", code, found.fingerprint));
    } catch (failure) {
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not find that device.";
    } finally {
      busy = false;
    }
  }
</script>

<section class="settings-group" aria-labelledby="android-remote-title">
  <h2 id="android-remote-title">Connect to another Burrata</h2>
  <p class="settings-group-hint">Opens the Burrata on your computer or another phone in this app. On that device choose Settings, Share on network, Pair. Press Back on its first screen to return to this phone.</p>
  {#if scanAvailable()}<div class="setting-row"><button type="button" data-testid="scan-qr" disabled={busy} onclick={() => void scan()}>Scan QR code</button></div>{/if}
  <PairCodeField {busy} onComplete={byNumber} hint="Or type the number it shows. It pairs when the last digit is in." />
  <details data-testid="android-remote-advanced">
    <summary>Advanced</summary>
    <p class="settings-group-hint">Paste the pairing link when the other device is not on this network.</p>
    <form class="setting-row" onsubmit={(event) => { event.preventDefault(); connect(); }}>
      <input aria-label="Pairing link" placeholder="burrata://pair?… or https://…#pair=CODE" bind:value={link} autocomplete="off" autocapitalize="off" spellcheck="false" />
      <button type="submit" disabled={!link.trim()}>Connect</button>
    </form>
  </details>
  {#if error}<p role="alert" class="settings-error">{error}</p>{/if}
</section>
