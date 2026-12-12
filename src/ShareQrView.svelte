<script lang="ts">
  import { untrack } from "svelte";
  import { call } from "./lib/api";
  import { partyTool, type PartyHostState } from "./lib/party";
  import { remaining, type ShareInvite, type ShareStatus } from "./lib/network-share";

  let { role = "guest", onclose }: { role?: "owner" | "guest" | "party"; onclose: () => void } = $props();

  let invite = $state<ShareInvite | null>(null);
  let error = $state("");
  let now = $state(Date.now());
  let kind = $state<"browser" | "app">("browser");
  let networkWide = $state(false);
  let until = $state<number | null>(null);
  let busy = $state(false);
  let closed = false;
  // Guest and party links are browser-only, so they wait for the certificate.
  let pending = false;
  // An owner can pair the native app at once; only the browser link waits.
  let browserPending = $state(false);
  // The owner invitation was issued before the certificate existed, so it has
  // no browser QR; re-issue until one is made (the old code is revoked).
  let needsBrowserQr = false;
  let shareUrl = $state<string | null>(null);
  const open = $derived(networkWide && (until === null || until * 1000 > now));

  const left = $derived(invite ? remaining(invite.expiresAt, now) : null);
  const expired = $derived(invite !== null && left === null);
  // The browser link is the same invitation: the daemon's address plus its code.
  const browserLink = $derived(invite?.link ?? (invite && shareUrl && !browserPending ? `${shareUrl}/#pair=${invite.code}` : null));
  const shownKind = $derived(invite?.appLink && (kind === "app" || (browserPending && !invite.qrSvg)) ? "app" : "browser");
  const svg = $derived(shownKind === "app" ? invite?.appQrSvg ?? null : invite?.qrSvg ?? null);
  const text = $derived(shownKind === "app" ? invite?.appLink ?? "" : browserLink ?? "");

  function close() { closed = true; onclose(); }

  async function create(change?: boolean, initialize = false): Promise<void> {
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
        invite = {
          role: "guest", code: link.code, display: link.display, expiresInSeconds: 0, expiresAt: link.expiresAt,
          singleUse: false, url: link.url, link: link.link, appLink: null, fingerprint: "", qrSvg: link.qrSvg, appQrSvg: null,
        };
      } else {
        if (initialize) {
          const status = await call<ShareStatus>("get_network_share", {});
          if (closed) return;
          const tlsPending = status.tls?.state === "pending";
          shareUrl = status.url ?? null;
          if (role === "owner") browserPending = tlsPending;
          else {
            pending = tlsPending;
            if (pending) return;
          }
          networkWide = status.guestOpen === true;
          until = status.guestOpenUntil ?? null;
        }
        const next = await call<ShareInvite>("create_share_invite", { role, ...(change === undefined ? {} : { networkWide: change }) });
        if (closed) return;
        invite = next;
        needsBrowserQr = role === "owner" && browserPending && !next.qrSvg;
        networkWide = next.networkWide ?? change ?? networkWide;
        if (next.guestOpenUntil !== undefined || change !== undefined) until = next.guestOpenUntil ?? null;
      }
    } catch (failure) {
      pending = false;
      needsBrowserQr = false;
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not create the invitation.";
    } finally {
      busy = false;
    }
  }

  function toggle(input: HTMLInputElement) {
    const change = input.checked;
    input.checked = open;
    void create(change);
  }

  async function watchBrowser(): Promise<void> {
    try {
      const status = await call<ShareStatus>("get_network_share", {});
      if (closed) return;
      shareUrl = status.url ?? shareUrl;
      browserPending = status.tls?.state === "pending";
      // Ask for a browser QR now that the link is real. When a request is in
      // flight this tick, the next tick tries again (needsBrowserQr stays set).
      if (needsBrowserQr && !browserPending && invite && !invite.qrSvg && !busy) void create();
    } catch {
      /* keep waiting; the native code is unaffected */
    }
  }

  $effect(() => {
    untrack(() => void create(undefined, true));
    const timer = setInterval(() => {
      now = Date.now();
      if (pending) void create(undefined, true);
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
  <h2 id="share-qr-title">{role === "owner" ? "Pair another device" : role === "party" ? "Join the party" : "Share a guest link"}</h2>
  {#if error}
    <p class="share-qr-error" role="alert">{error}</p>
    <button type="button" onclick={() => void create(undefined, true)}>Try again</button>
  {:else if invite}
    <p class="share-qr-hint">
      {role === "owner" ? "Scan with the device you want to pair. The code works once." : role === "party" ? "Scan to join: search and add tracks to the queue, within the limits you set." : "Anyone who scans this can browse and play on their own device."}
    </p>
    {#if role === "owner" && invite.appLink}
      <div class="share-qr-kind" role="group" aria-label="Link type">
        <button type="button" aria-pressed={shownKind === "browser"} disabled={browserPending && !invite.qrSvg} onclick={() => (kind = "browser")}>Browser</button>
        <button type="button" aria-pressed={shownKind === "app"} onclick={() => (kind = "app")}>Burrata app</button>
      </div>
    {/if}
    <div class="share-qr-code" class:expired>
      {#if svg}{@html svg}{:else if browserPending}<p>Preparing the browser certificate. The Burrata app code works now.</p>{:else}<p>Browser sharing needs a reachable DNS or .local name. Check the certificate in sharing settings.</p>{/if}
      {#if expired}<div class="share-qr-expired">Expired</div>{/if}
    </div>
    <p class="share-qr-code-text">Code <strong data-testid="share-code">{invite.display}</strong></p>
    <p class="share-qr-url" data-testid="share-link">{text}</p>
    <p class="share-qr-expiry">{expired ? "This link has expired." : `Expires in ${left}`}</p>
    <div class="share-qr-actions">
      {#if role === "guest"}
        <label><input type="checkbox" checked={open} disabled={busy} onchange={(event) => toggle(event.currentTarget)} /> Anyone on this network can join without a code</label>
      {/if}
      <button type="button" disabled={busy} onclick={() => void create()}>{expired ? "Make a new link" : "New link"}</button>
    </div>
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
  .share-qr-kind { display: flex; gap: 0.4rem; }
  .share-qr-kind button[aria-pressed="true"] { outline: 2px solid var(--accent, #b8ec8c); }
  .share-qr-error { color: #ff8a80; }
</style>
