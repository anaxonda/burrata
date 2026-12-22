<script lang="ts">
  import { copyText } from "./lib/copy-text";
  import { untrack } from "svelte";
  import { call } from "./lib/api";
  import PartyHat from "./PartyHat.svelte";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
  import { remaining, type ShareInvite, type ShareStatus } from "./lib/network-share";

  /** `owner`: pair a device (one QR and one number). `party`: the party's guest link. */
  let { role = "owner", onclose, children }: { role?: "owner" | "party"; onclose: () => void; children?: import("svelte").Snippet } = $props();

  let invite = $state<ShareInvite | null>(null);
  let error = $state("");
  let copyStatus = $state("");
  let partySettings = $state<PartyHostState["settings"] | null>(null);

  async function copyLink() {
    if (!invite?.link || expired) return;
    try {
      await copyText(invite.link);
      copyStatus = "Copied";
    } catch { copyStatus = "Copy the link above."; }
  }
  let now = $state(Date.now());
  let busy = $state(false);
  /** Party links: plain HTTP on the local network is in use / switched on. */
  let plainLink = $state(false);
  let plainEnabled = $state(true);
  let trusted = $state(false);
  /** Why guests get no plain-HTTP link although it is switched on. */
  let plainReason = $state("");
  let closed = false;
  // Guest and party links are browser-only, so they wait for the certificate.
  let pending = false;
  // An owner can pair the native app at once; only the browser QR waits for
  // the certificate.
  let browserPending = $state(false);
  // The owner invitation was issued before the certificate existed, so it has
  // no browser QR; re-issue until one is made (the old code is revoked).
  let needsBrowserQr = false;

  const left = $derived(invite ? remaining(invite.expiresAt, now) : null);
  const expired = $derived(invite !== null && left === null);

  function close() { closed = true; onclose(); }

  async function create(initialize = false): Promise<void> {
    if (busy || closed) return;
    busy = true;
    error = "";
    try {
      if (role === "party") {
        const current = await partyTool<PartyHostState>("get_party");
        if (closed) return;
        if (!current.active) throw new Error("The party has ended.");
        const party = current;
        const link = party.link;
        copyStatus = "";
        partySettings = party.settings ?? null;
        pending = link?.pending === true;
        if (pending) return;
        if (!link) throw new Error("The party has no link yet.");
        plainLink = link.plainHttp === true;
        invite = {
          role: "guest", code: link.code, display: link.display, expiresInSeconds: 0, expiresAt: link.expiresAt,
          singleUse: false, url: link.url, link: link.link, appLink: null, fingerprint: "", qrSvg: link.qrSvg, appQrSvg: null,
        };
        plainEnabled = link.plainHttpEnabled === true;
        trusted = link.browserTrusted === true;
        plainReason = typeof link.plainHttpReason === "string" ? link.plainHttpReason : "";
      } else {
        if (initialize) {
          const status = await call<ShareStatus>("get_network_share", {});
          if (closed) return;
          const tlsPending = status.tls?.state === "pending";
          if (role === "owner") browserPending = tlsPending;
          else {
            pending = tlsPending;
            if (pending) return;
          }
        }
        const next = await call<ShareInvite>("create_share_invite", { role: "owner" });
        if (closed) return;
        invite = next;
        needsBrowserQr = role === "owner" && browserPending && !next.qrSvg;
      }
    } catch (failure) {
      pending = false;
      needsBrowserQr = false;
      error = errorText(failure, "Could not create the invitation.");
    } finally {
      busy = false;
    }
  }

  async function watchBrowser(): Promise<void> {
    try {
      const status = await call<ShareStatus>("get_network_share", {});
      if (closed) return;
      browserPending = status.tls?.state === "pending";
      // Ask for a browser QR now that the link is real. When a request is in
      // flight this tick, the next tick tries again (needsBrowserQr stays set).
      if (needsBrowserQr && !browserPending && invite && !invite.qrSvg && !busy) void create();
    } catch {
      /* keep waiting; the native code is unaffected */
    }
  }

  $effect(() => {
    untrack(() => void create(true));
    const timer = setInterval(() => {
      now = Date.now();
      if (pending) void create(true);
      else if ((browserPending || needsBrowserQr) && invite) void watchBrowser();
    }, 1000);
    return () => { closed = true; clearInterval(timer); };
  });
  $effect(() => {
    const key = (event: KeyboardEvent) => event.key === "Escape" && close();
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });
</script>

<div class="share-qr" role="dialog" aria-modal="true" aria-labelledby="share-qr-title">
  <button class="share-qr-close" type="button" aria-label="Close" onclick={close}>✕</button>
  <h2 id="share-qr-title" class:party-heading={role === "party"}>{#if role === "party"}<PartyHat size={32} />{/if}{role === "party" ? "Join the party" : "Add a device"}</h2>
  {#if error}
    <p class="share-qr-error" role="alert">{error}</p>
    <button type="button" onclick={() => void create(true)}>Try again</button>
  {:else if invite}
    <p class="share-qr-hint">
      {role === "party" ? "Scan to join: search and add tracks to the queue, within the limits you set." : "Scan this with the other device, or type the number there."}
    </p>
    <div class="share-qr-code" class:expired>
      {#if invite.qrSvg}{@html invite.qrSvg}{:else if browserPending}<p>Preparing the browser certificate. The code below works for the Burrata app now.</p>{:else}<p>No network address was found for this device. Connect to a network and try again.</p>{/if}
      {#if expired}<div class="share-qr-expired">Expired</div>{/if}
    </div>
    {#if role === "owner"}<p class="share-qr-code-text"><strong data-testid="share-code">{invite.display}</strong></p>{/if}
    {#if role === "party"}
      <p class="share-qr-url" data-testid="share-link">{invite.link}</p>
      <button type="button" class="secondary" disabled={expired} onclick={() => void copyLink()}>Copy link</button>
      {#if copyStatus}<small role="status">{copyStatus}</small>{/if}
      {#if partySettings}
        <p class="share-qr-note">{partySettings.shareLibrary ? "Online search and your library" : "Online search only"} · Play next {partySettings.allowPlayNext ? "on" : "off"} · {partySettings.skipMode === "vote" ? "Vote to skip" : partySettings.skipMode === "direct" ? "Skip without voting" : "Skipping off"}</p>
      {/if}
    {/if}
    {#if role === "owner"}<p class="share-qr-expiry">{expired ? "This code has expired." : `Works once, expires in ${left}`}</p>{/if}
    {#if expired}<button type="button" disabled={busy} onclick={() => void create()}>Make a new code</button>{/if}
    {#if role === "party" && plainLink}
      <p class="share-qr-note" data-testid="plain-http-note">Guest links use plain HTTP on your local network.</p>
    {:else if role === "party" && plainReason && !trusted}
      <p class="share-qr-note" data-testid="plain-http-note">{plainReason.charAt(0).toUpperCase()}{plainReason.slice(1)}. Guest links use HTTPS.</p>
    {:else if role === "party" && !plainEnabled && !trusted}
      <p class="share-qr-note" data-testid="plain-http-note">Guest links use HTTPS; guests' phones will warn about the certificate.</p>
    {/if}
  {:else}
    <p>Creating…</p>
  {/if}
  {@render children?.()}
</div>

<style>
  .share-qr { position: fixed; inset: 0; z-index: 1000; display: flex; flex-direction: column; align-items: center; justify-content: safe center; overflow: auto; gap: 0.6rem; background: var(--base, #111); color: var(--text, #eee); padding: 1.5rem; text-align: center; }
  .share-qr-close { position: absolute; top: 1rem; right: 1rem; }
  .party-heading { display: flex; align-items: center; gap: 0.45rem; }
  .share-qr-code { position: relative; flex: none; width: min(58vmin, 420px); aspect-ratio: 1; background: #fff; border-radius: 12px; overflow: hidden; }
  .share-qr-code p { color: #222; padding: 1rem; }
  .share-qr-code :global(svg) { width: 100%; height: 100%; display: block; }
  .share-qr-code.expired :global(svg) { opacity: 0.08; }
  .share-qr-expired { position: absolute; inset: 0; display: grid; place-items: center; color: #222; font-size: 2rem; font-weight: 700; }
  .share-qr-code-text strong { font-size: 1.8rem; letter-spacing: 0.15em; }
  .share-qr-url { max-width: 90vw; word-break: break-all; opacity: 0.8; font-family: monospace; }
  .share-qr-note { font-size: 0.85rem; opacity: 0.8; margin: 0; }
  .share-qr-error { color: var(--danger, #ff8a80); }
</style>
