<script lang="ts">
  import { call } from "./lib/api";
  import type { PairingPayload, RemoteStatus } from "./lib/remote-server";
  import PairCodeField from "./PairCodeField.svelte";

  import { downloadLink, linkCall, preferredDestination, rememberDestination, type Destination } from "./lib/download-link.svelte";
  let { reload = () => location.reload(), downloads = false }: { reload?: () => void; downloads?: boolean } = $props();
  let serverName = $state("Home");
  let destination = $state<Destination>(preferredDestination());

  let status = $state<RemoteStatus>({ paired: false, enabled: false });
  let text = $state("");
  let typedAddress = $state("");
  let payload = $state<PairingPayload | null>(null);
  /** The fingerprint to pin: from the pairing link, or shown by the server for the user to confirm. */
  let fingerprint = $state("");
  let fromLink = $state(false);
  let busy = $state(false);
  let error = $state("");
  let notice = $state("");

  const message = (failure: unknown, fallback: string) =>
    typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback;

  async function refresh(): Promise<void> {
    try {
      status = downloads ? await linkCall<RemoteStatus>("status") : await call<RemoteStatus>("remote_status");
    } catch {
      status = { paired: false, enabled: false };
    }
  }
  $effect(() => {
    void refresh();
  });

  function clearForm(): void {
    text = "";
    typedAddress = "";
    payload = null;
    fingerprint = "";
    fromLink = false;
  }

  /** Read the pasted link or code; show the certificate fingerprint when the link does not carry one. */
  async function review(): Promise<void> {
    busy = true;
    error = "";
    notice = "";
    payload = null;
    fingerprint = "";
    try {
      const parsed = await call<PairingPayload>("remote_parse_pairing", { text });
      const addresses = parsed.addresses.length ? parsed.addresses : typedAddress.trim() ? [typedAddress.trim()] : [];
      if (!addresses.length) {
        payload = { ...parsed, addresses: [] };
        error = "That is only a code. Enter the server's address (for example https://192.168.1.5:7878) and check again.";
        return;
      }
      if (parsed.fingerprint) {
        fromLink = true;
        fingerprint = parsed.fingerprint;
      } else {
        fromLink = false;
        let lastFailure: unknown = null;
        for (const address of addresses) {
          try {
            fingerprint = await call<string>("remote_probe_fingerprint", { address });
            break;
          } catch (failure) {
            lastFailure = failure;
          }
        }
        if (!fingerprint && addresses.every((address) => !address.startsWith("http://"))) throw lastFailure ?? new Error("Cannot reach the server.");
      }
      payload = { ...parsed, addresses };
    } catch (failure) {
      error = message(failure, "Could not read the pairing code.");
    } finally {
      busy = false;
    }
  }

  async function pair(): Promise<void> {
    if (!payload) return;
    busy = true;
    error = "";
    try {
      if (downloads) {
        status = await linkCall<RemoteStatus>("pair", { addresses: payload.addresses, code: payload.code, fingerprint, name: serverName });
        downloadLink.set(status);
        notice = "Download server linked.";
      } else {
      status = await call<RemoteStatus>("remote_pair", { addresses: payload.addresses, code: payload.code, fingerprint: fingerprint || null });
      notice = "Paired. Choose “Use this server” to open its library.";
      }
      clearForm();
    } catch (failure) {
      error = message(failure, "Pairing failed.");
    } finally {
      busy = false;
    }
  }

  /** The typed number: find the Burrata showing it on this network, pin its certificate, pair. */
  async function pairByNumber(code: string): Promise<void> {
    busy = true;
    error = "";
    notice = "";
    try {
      const found = await call<{ addresses: string[]; fingerprint: string }>("discover_pairing_host", { code });
      status = await call<RemoteStatus>("remote_pair", { addresses: found.addresses, code, fingerprint: found.fingerprint });
      notice = "Paired. Choose “Use this server” to open its library.";
      clearForm();
    } catch (failure) {
      error = message(failure, "Pairing failed.");
    } finally {
      busy = false;
    }
  }

  async function useServer(enabled: boolean): Promise<void> {
    busy = true;
    error = "";
    try {
      await call("remote_set_enabled", { enabled });
      reload();
    } catch (failure) {
      error = message(failure, "Could not switch.");
    } finally {
      busy = false;
    }
  }

  async function forget(): Promise<void> {
    if (!confirm("Forget this server? You will need a new pairing code to connect again.")) return;
    busy = true;
    error = "";
    try {
      const wasEnabled = status.enabled;
      status = downloads ? await linkCall<RemoteStatus>("forget") : await call<RemoteStatus>("remote_forget");
      if (downloads) downloadLink.set(status);
      if (wasEnabled) reload();
    } catch (failure) {
      error = message(failure, "Could not forget the server.");
    } finally {
      busy = false;
    }
  }
</script>

<section class="settings-group remote-server" aria-labelledby={downloads ? "download-link-title" : "remote-server-title"}>
  {#if downloads}
    <h2 id="download-link-title">Download server</h2>
    <p class="settings-group-hint">Keep this computer’s library and playback. Send downloads to your server and play imported music through your Jellyfin source.</p>
  {:else}
  <h2 id="remote-server-title">Connect to a Burrata server</h2>
  <p class="settings-group-hint">
    Use the library of a Burrata server running on another computer. Its music plays through this app's own audio engine. Your local library is untouched and returns when you switch back.
  </p>

  {/if}
  {#if status.paired}
    <div class="remote-server-card" role="group" aria-label="Paired server">
      <p><strong>{status.address}</strong></p>
      <p class="settings-group-hint">Paired as {status.name} ({status.tier} access). Certificate fingerprint: <code>{status.fingerprint || "none (this computer)"}</code></p>
      <p>{status.enabled ? "This app is using the server." : "This app is using this computer's library."}</p>
      <div class="remote-server-actions">
        {#if downloads}
          <label>Default download destination
            <select bind:value={destination} onchange={(event) => rememberDestination(event.currentTarget.value as Destination)}>
              <option value="device">This computer</option><option value="server">On {status.name}</option>
            </select>
          </label>
        {:else if status.enabled}
          <button type="button" disabled={busy} onclick={() => void useServer(false)}>Use this computer's library</button>
        {:else}
          <button type="button" disabled={busy} onclick={() => void useServer(true)}>Use this server</button>
        {/if}
        <button type="button" disabled={busy} onclick={() => void forget()}>Forget this server</button>
      </div>
    </div>
  {/if}

  <div class="remote-server-form">
    <PairCodeField {busy} onComplete={pairByNumber} hint="On the other Burrata open Settings, Share on network, Pair, and type the number it shows. It pairs when the last digit is in." />
  </div>

  <details class="remote-server-advanced" data-testid="remote-advanced">
    <summary>Advanced</summary>
  <form
    class="remote-server-form"
    onsubmit={(event) => {
      event.preventDefault();
      void (payload && payload.addresses.length ? pair() : review());
    }}
  >
    {#if downloads}<label>Server name<input maxlength="64" bind:value={serverName} /></label>{/if}
    <label>
      Pairing link or code
      <textarea
        bind:value={text}
        rows="2"
        spellcheck="false"
        autocomplete="off"
        placeholder="https://…/#pair=…  or  1234 5678"
        oninput={() => { payload = null; fingerprint = ""; }}
      ></textarea>
    </label>
    <p class="settings-group-hint">Paste the link or address when the other Burrata is not on this network (or on a server run <code>burrata-daemon pair</code>).</p>
    {#if !payload || payload.addresses.length === 0}
      <label>
        Server address (only if you pasted just a code)
        <input bind:value={typedAddress} spellcheck="false" autocomplete="off" placeholder="https://192.168.1.5:7878" />
      </label>
    {/if}
    {#if payload && payload.addresses.length}
      <div class="remote-server-confirm" role="group" aria-label="Confirm the server">
        <p>Server: <strong>{payload.addresses.join(", ")}</strong></p>
        {#if fromLink}
          <p>Certificate fingerprint from the pairing link (this app will only talk to a server presenting it): <code>{fingerprint}</code></p>
        {:else if fingerprint}
          <p>The server presented this certificate fingerprint. Compare it with the one <code>burrata-daemon fingerprint</code> prints on the server, and continue only if they are identical:</p>
          <p><code>{fingerprint}</code></p>
        {/if}
      </div>
    {/if}
    <div class="remote-server-actions">
      {#if payload && payload.addresses.length}
        <button type="submit" disabled={busy}>{fromLink ? "Pair" : "They match: pair"}</button>
        <button type="button" disabled={busy} onclick={() => { payload = null; fingerprint = ""; }}>Cancel</button>
      {:else}
        <button type="submit" disabled={busy || !text.trim()}>Check</button>
      {/if}
    </div>
  </form>
  </details>
  {#if error}<p role="alert" class="settings-error">{error}</p>{/if}
  {#if notice}<p role="status" class="settings-group-hint">{notice}</p>{/if}
</section>

<style>
  .remote-server-form { display:grid; gap:8px; max-width:560px; }
  .remote-server-form label { display:grid; gap:4px; font-size:13px; }
  .remote-server-form textarea, .remote-server-form input { font:inherit; width:100%; box-sizing:border-box; }
  .remote-server-advanced { margin-top: 10px; }
  .remote-server-actions { display:flex; gap:8px; flex-wrap:wrap; }
  .remote-server-card, .remote-server-confirm { display:grid; gap:4px; margin:8px 0; }
  code { overflow-wrap:anywhere; }
</style>
