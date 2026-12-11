<script lang="ts">
  import { call } from "./lib/api";
  import { remaining, type ShareInvite } from "./lib/network-share";

  let { role = "guest", onclose }: { role?: "owner" | "guest"; onclose: () => void } = $props();

  let invite = $state<ShareInvite | null>(null);
  let error = $state("");
  let now = $state(Date.now());
  let kind = $state<"browser" | "app">("browser");
  let networkWide = $state(false);

  const left = $derived(invite ? remaining(invite.expiresAt, now) : null);
  const expired = $derived(invite !== null && left === null);
  const svg = $derived(kind === "app" && invite?.appQrSvg ? invite.appQrSvg : invite?.qrSvg ?? null);
  const text = $derived(kind === "app" && invite?.appLink ? invite.appLink : invite?.link ?? invite?.appLink ?? "");

  async function create(): Promise<void> {
    error = "";
    try {
      invite = await call<ShareInvite>("create_share_invite", { role, ...(networkWide ? { networkWide: true } : {}) });
    } catch (failure) {
      invite = null;
      error = typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Could not create the invitation.";
    }
  }

  $effect(() => {
    void create();
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });
  $effect(() => {
    const key = (event: KeyboardEvent) => event.key === "Escape" && onclose();
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });
</script>

<div class="share-qr" role="dialog" aria-modal="true" aria-labelledby="share-qr-title">
  <button class="share-qr-close" type="button" aria-label="Close" onclick={onclose}>✕</button>
  <h2 id="share-qr-title">{role === "owner" ? "Pair another device" : "Share a guest link"}</h2>
  {#if error}
    <p class="share-qr-error" role="alert">{error}</p>
    <button type="button" onclick={() => void create()}>Try again</button>
  {:else if invite}
    <p class="share-qr-hint">
      {role === "owner" ? "Scan with the device you want to pair. The code works once." : "Anyone who scans this can browse and play on their own device."}
    </p>
    {#if role === "owner" && invite.appLink}
      <div class="share-qr-kind" role="group" aria-label="Link type">
        <button type="button" aria-pressed={kind === "browser"} onclick={() => (kind = "browser")}>Browser</button>
        <button type="button" aria-pressed={kind === "app"} onclick={() => (kind = "app")}>Burrata app</button>
      </div>
    {/if}
    <div class="share-qr-code" class:expired>
      {#if svg}{@html svg}{:else}<p>No address to encode yet.</p>{/if}
      {#if expired}<div class="share-qr-expired">Expired</div>{/if}
    </div>
    <p class="share-qr-code-text">Code <strong data-testid="share-code">{invite.display}</strong></p>
    <p class="share-qr-url" data-testid="share-link">{text}</p>
    <p class="share-qr-expiry">{expired ? "This link has expired." : `Expires in ${left}`}</p>
    <div class="share-qr-actions">
      {#if role === "guest"}
        <label><input type="checkbox" bind:checked={networkWide} onchange={() => void create()} /> Anyone on this network can join without a code</label>
      {/if}
      <button type="button" onclick={() => void create()}>{expired ? "Make a new link" : "New link"}</button>
    </div>
  {:else}
    <p>Creating…</p>
  {/if}
</div>

<style>
  .share-qr { position: fixed; inset: 0; z-index: 1000; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 0.6rem; background: var(--bg, #111); color: var(--text, #eee); padding: 1.5rem; text-align: center; }
  .share-qr-close { position: absolute; top: 1rem; right: 1rem; }
  .share-qr-code { position: relative; width: min(70vmin, 520px); aspect-ratio: 1; background: #fff; border-radius: 12px; overflow: hidden; }
  .share-qr-code :global(svg) { width: 100%; height: 100%; display: block; }
  .share-qr-code.expired :global(svg) { opacity: 0.08; }
  .share-qr-expired { position: absolute; inset: 0; display: grid; place-items: center; color: #222; font-size: 2rem; font-weight: 700; }
  .share-qr-code-text strong { font-size: 1.8rem; letter-spacing: 0.15em; }
  .share-qr-url { max-width: 90vw; word-break: break-all; opacity: 0.8; font-family: monospace; }
  .share-qr-kind { display: flex; gap: 0.4rem; }
  .share-qr-kind button[aria-pressed="true"] { outline: 2px solid var(--accent, #b8ec8c); }
  .share-qr-error { color: #ff8a80; }
</style>
