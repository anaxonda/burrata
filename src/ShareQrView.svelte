<script lang="ts">
  import { untrack } from "svelte";
  import { call, capabilities } from "./lib/api";
  import { errorText, partyTool, type PartyHostState } from "./lib/party";
  import { remaining, shortFingerprint, type ShareInvite, type ShareStatus } from "./lib/network-share";

  /** `owner`: pair a device (one QR and one number). `party`: the party's guest link. */
  let { role = "owner", onclose }: { role?: "owner" | "party"; onclose: () => void } = $props();

  let invite = $state<ShareInvite | null>(null);
  let error = $state("");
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
  const canToggle = $derived(role === "party" && capabilities().tauri);

  function close() { closed = true; onclose(); }

  async function create(initialize = false): Promise<void> {
    if (busy || closed) return;
    busy = true;
    error = "";
    try {
      if (role === "party") {
        const current = await partyTool<PartyHostState>("get_party");
        if (closed) return;
        if (pending && !current.active) throw new Error("The party has ended.");
        const party = current.active ? current : await partyTool<PartyHostState>("party_start");
        const link = party.link;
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

  /** Switch the plain-HTTP guest listener; the link and QR follow. */
  async function setPlain(on: boolean): Promise<void> {
    error = "";
    try {
      await call("set_network_share", { enabled: true, plainHttp: on });
      plainEnabled = on;
    } catch (failure) {
      error = errorText(failure, "Could not change guest links.");
    }
    await create();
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
  <h2 id="share-qr-title">{role === "party" ? "Join the party" : "Pair"}</h2>
  {#if error}
    <p class="share-qr-error" role="alert">{error}</p>
    <button type="button" onclick={() => void create(true)}>Try again</button>
  {:else if invite}
    <p class="share-qr-hint">
      {role === "party" ? "Scan to join: search and add tracks to the queue, within the limits you set." : "Scan this with the other device, or type the number there."}
    </p>
    <div class="share-qr-code" class:expired>
      {#if invite.qrSvg}{@html invite.qrSvg}{:else if browserPending}<p>Preparing the browser certificate. The code below works for the Burrata app now.</p>{:else}<p>Browser sharing needs a reachable DNS or .local name. Check the certificate in sharing settings.</p>{/if}
      {#if expired}<div class="share-qr-expired">Expired</div>{/if}
    </div>
    {#if role === "owner"}<p class="share-qr-code-text"><strong data-testid="share-code">{invite.display}</strong></p>{/if}
    {#if role === "party"}<p class="share-qr-url" data-testid="share-link">{invite.link}</p>{/if}
    {#if role === "owner" && invite.fingerprint}
      <p class="share-qr-fp" data-testid="share-fingerprint">Certificate <code>{shortFingerprint(invite.fingerprint)}</code>. If a browser warns about the certificate, continue only when it shows this fingerprint.</p>
    {/if}
    {#if role === "owner"}<p class="share-qr-expiry">{expired ? "This code has expired." : `Works once, expires in ${left}`}</p>{/if}
    {#if expired}<button type="button" disabled={busy} onclick={() => void create()}>Make a new code</button>{/if}
    {#if role === "party" && plainLink}
      <p class="share-qr-note" data-testid="plain-http-note">Guest links use plain HTTP on your local network.</p>
    {:else if role === "party" && plainReason && !trusted}
      <p class="share-qr-note" data-testid="plain-http-note">{plainReason.charAt(0).toUpperCase()}{plainReason.slice(1)}. Guest links use HTTPS.</p>
    {:else if role === "party" && canToggle && !plainEnabled && !trusted}
      <p class="share-qr-note" data-testid="plain-http-note">Guest links use HTTPS; guests' phones will warn about the certificate.</p>
    {/if}
    {#if canToggle}
      <label class="share-qr-plain"><input type="checkbox" checked={plainEnabled} onchange={(event) => void setPlain(event.currentTarget.checked)} /> Use plain HTTP for guest links</label>
    {/if}
  {:else}
    <p>Creating…</p>
  {/if}
</div>

<style>
  .share-qr { position: fixed; inset: 0; z-index: 1000; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 0.6rem; background: var(--bg, #111); color: var(--text, #eee); padding: 1.5rem; text-align: center; }
  .share-qr-close { position: absolute; top: 1rem; right: 1rem; }
  .share-qr-code { position: relative; width: min(70vmin, 520px); aspect-ratio: 1; background: #fff; border-radius: 12px; overflow: hidden; }
  .share-qr-code p { color: #222; padding: 1rem; }
  .share-qr-code :global(svg) { width: 100%; height: 100%; display: block; }
  .share-qr-code.expired :global(svg) { opacity: 0.08; }
  .share-qr-expired { position: absolute; inset: 0; display: grid; place-items: center; color: #222; font-size: 2rem; font-weight: 700; }
  .share-qr-code-text strong { font-size: 1.8rem; letter-spacing: 0.15em; }
  .share-qr-url { max-width: 90vw; word-break: break-all; opacity: 0.8; font-family: monospace; }
  .share-qr-note { font-size: 0.85rem; opacity: 0.8; margin: 0; }
  .share-qr-fp { font-size: 0.85rem; opacity: 0.8; margin: 0; max-width: 32rem; }
  .share-qr-plain { font-size: 0.85rem; opacity: 0.8; }
  .share-qr-error { color: #ff8a80; }
</style>
