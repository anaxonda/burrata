<script lang="ts">
  import { call, capabilities } from "./lib/api";
  import { indicatorLabel, indicatorState, type ShareStatus } from "./lib/network-share";
  import { clampShareIndicatorCenter } from "./lib/share-indicator-layout";
  import { partyTool, type PartyHostState } from "./lib/party";

  /** Playback-bar status that opens Devices & Sharing. An active Party remains visible while its settings are open. */
  let { intervalMs = 15000, onMode, onOpen, here = false }: { intervalMs?: number; here?: boolean; onMode?: (mode: ReturnType<typeof indicatorState>) => void; onOpen?: () => void } = $props();

  let status = $state<ShareStatus | null>(null);
  let party = $state<PartyHostState | null>(null);
  let toasts = $state<{ id: number; text: string }[]>([]);
  let lastSeq: number | null = null;

  const mode = $derived(indicatorState(status));
  $effect(() => onMode?.(mode));
  const connectedCount = $derived(mode === "party" && party?.active ? party.connected ?? 0 : status?.connected ?? 0);
  const label = $derived(mode === "party" ? `Party mode on · ${connectedCount} connected`
    : mode === "off" ? "Devices and Sharing" : indicatorLabel(status));

  let refreshingStatus = false;
  let refreshStatusAgain = false;
  async function refresh(): Promise<void> {
    if (capabilities().guest) return;
    if (refreshingStatus) { refreshStatusAgain = true; return; }
    refreshingStatus = true;
    try {
      do {
        refreshStatusAgain = false;
        try { status = await call<ShareStatus>("get_network_share"); }
        catch { status = null; }
      } while (refreshStatusAgain && document.visibilityState !== "hidden");
    } finally { refreshingStatus = false; }
  }
  let statusTimer: ReturnType<typeof setInterval> | null = null;
  function stopStatusTimer(): void {
    if (statusTimer) clearInterval(statusTimer);
    statusTimer = null;
  }
  function startStatusTimer(): void {
    stopStatusTimer();
    if (document.visibilityState === "hidden") return;
    statusTimer = setInterval(() => void refresh(), intervalMs);
  }
  $effect(() => {
    const visibility = () => {
      if (document.visibilityState === "hidden") stopStatusTimer();
      else { void refresh(); startStatusTimer(); }
    };
    document.addEventListener("visibilitychange", visibility);
    if (document.visibilityState !== "hidden") { void refresh(); startStatusTimer(); }
    return () => { stopStatusTimer(); document.removeEventListener("visibilitychange", visibility); };
  });

  /** While a party runs: poll it, and toast the host when a guest adds a track. */
  let refreshingParty = false;
  let refreshPartyAgain = false;
  async function refreshParty(): Promise<void> {
    if (refreshingParty) { refreshPartyAgain = true; return; }
    refreshingParty = true;
    try {
      do {
        refreshPartyAgain = false;
        try {
          const next = await partyTool<PartyHostState>("get_party");
          party = next;
          const adds = next.recentAdds ?? [];
          if (lastSeq === null) {
            lastSeq = adds.reduce((top, add) => Math.max(top, add.seq), 0);
            continue;
          }
          for (const add of adds.filter((a) => a.seq > (lastSeq ?? 0))) {
            const id = add.seq;
            toasts = [...toasts, { id, text: `${add.name} added ${add.title}` }];
            setTimeout(() => (toasts = toasts.filter((t) => t.id !== id)), 5000);
          }
          lastSeq = adds.reduce((top, add) => Math.max(top, add.seq), lastSeq ?? 0);
        } catch {
          party = null;
        }
      } while (refreshPartyAgain && document.visibilityState !== "hidden");
    } finally { refreshingParty = false; }
  }
  $effect(() => {
    if (mode !== "party") {
      party = null;
      lastSeq = null;
      return;
    }
    let timer: ReturnType<typeof setInterval> | null = null;
    const stop = () => { if (timer) clearInterval(timer); timer = null; };
    const start = () => {
      stop();
      if (document.visibilityState === "hidden") return;
      void refreshParty();
      timer = setInterval(() => void refreshParty(), Math.min(intervalMs, 4000));
    };
    const visibility = () => {
      if (document.visibilityState === "hidden") stop();
      else start();
    };
    document.addEventListener("visibilitychange", visibility);
    start();
    return () => { stop(); document.removeEventListener("visibilitychange", visibility); };
  });

  /** Sit just right of the cover art, in the bar's own space: the art stays at the far left, nothing grows taller,
   * and the track text is moved over by the icon's width (`--share-w` on the bar). */
  function besideCover(node: HTMLElement) {
    const footer = node.closest<HTMLElement>("footer.player");
    // The indicator is a direct child of the bar (desktop) or of its .now-playing row (phone); the footer is the positioned ancestor.
    if (!footer || (node.parentElement !== footer && !node.parentElement?.classList.contains("now-playing"))) return;
    const place = () => {
      delete node.dataset.place;
      const art = footer.querySelector<HTMLElement>(".now-playing-open .mini-art");
      const bar = footer.getBoundingClientRect();
      if (art && art.offsetParent !== null) {
        const cover = art.getBoundingClientRect();
        node.style.left = `${Math.round(cover.right - bar.left + 6)}px`;
        node.style.top = `${Math.round(clampShareIndicatorCenter(cover.top - bar.top + cover.height / 2, node.offsetHeight, bar.height))}px`;
        node.style.transform = "translateY(-50%)";
        footer.style.setProperty("--share-w", `${node.offsetWidth + 6}px`);
      } else {
        // Now Playing: no cover in the bar. Sit in the free middle of the time row under the seek bar (between the
        // elapsed and total time), where nothing else is: never over the lyrics, queue, track info or a transport button.
        footer.style.removeProperty("--share-w");
        const scrubber = footer.querySelector<HTMLElement>(".player-scrubber");
        const time = scrubber?.querySelector<HTMLElement>(".time");
        const row = scrubber?.getBoundingClientRect();
        if (!scrubber || !time || !row || row.width === 0) {
          // Live radio has no time row: in Now Playing the marker takes a place of its own at the end of the title row.
          if (node.parentElement?.classList.contains("now-playing") && !node.parentElement.querySelector(".np-return")) node.dataset.place = "inline";
          for (const key of ["left", "top", "right", "transform"]) node.style.removeProperty(key);
          return;
        }
        if (row.left < bar.left - 1) {
          // Landscape: the seek row spans the whole screen under a two-column Now Playing, so the bar's own column has no
          // time row. Use the empty top-right corner of the controls column, level with the collapse chevron.
          node.style.left = "auto";
          node.style.right = "12px";
          node.style.top = "calc(var(--sai-top) + 22px)";
          node.style.transform = "none";
          return;
        }
        const clock = time.getBoundingClientRect();
        // On a short phone the title row beside the cover is the positioned ancestor, not the bar.
        const origin = node.offsetParent?.getBoundingClientRect() ?? bar;
        node.style.left = `${Math.round(row.left - origin.left + row.width / 2 - node.offsetWidth / 2)}px`;
        node.style.top = `${Math.round(bar.top - origin.top + clampShareIndicatorCenter(clock.top - bar.top + clock.height / 2, node.offsetHeight, bar.height))}px`;
        node.style.transform = "translateY(-50%)";
      }
      node.style.right = "auto";
    };
    const resize = new ResizeObserver(place);
    resize.observe(footer); resize.observe(node);
    const mutate = new MutationObserver(place);
    mutate.observe(footer, { childList: true, subtree: true });
    place();
    return { destroy() { resize.disconnect(); mutate.disconnect(); footer.style.removeProperty("--share-w"); } };
  }
</script>

{#if status && (!here || mode === "party")}
  <button type="button" class="share-indicator-button" use:besideCover data-state={mode} aria-label={label} title={label} onclick={() => onOpen?.()}>
    <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><circle cx="8" cy="8" r="2" fill="currentColor"/><path d="M4 4a5.7 5.7 0 0 0 0 8M12 4a5.7 5.7 0 0 1 0 8" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/></svg>
    {#if mode === "party"}<span class="share-indicator-text">Party</span>{/if}
    {#if mode === "party"}<span class="share-indicator-count">{connectedCount}</span>{/if}
  </button>
{/if}
{#if toasts.length}
  <div class="party-toasts" role="status" aria-live="polite" data-testid="party-toasts">
    {#each toasts as toast (toast.id)}<div class="party-toast">{toast.text}</div>{/each}
  </div>
{/if}

<style>
  /* On desktop the icon sits outside the footer grid, at the bar's far left, in every state (faint when off). */
  :global(.app-shell:not(.phone) footer.player) { position: relative; }
  :global(footer.player .now-playing-open > .player-track-copy) { margin-left: var(--share-w, 0px); }
  /* The desktop icon is out of the footer grid and as wide as its content. */
  :global(footer.player > .share-indicator-button) { position: absolute; left: 12px; top: 50%; transform: translateY(-50%); z-index: 3; width: auto; max-width: max-content; justify-self: start; }
  /* Never taller than 40px or touching the bar's top/bottom edge (placement clamps in besideCover): a ring that fills the bar crowds the progress line. */
  .share-indicator-button { box-sizing: border-box; max-height: 40px; aspect-ratio: auto; --share-colour: var(--accent, #b8ec8c); display: inline-flex; align-items: center; gap: 0.25rem; padding: 0.15rem 0.45rem; min-height: 24px; border-radius: var(--preset-corner, 999px); background: transparent; color: var(--share-colour); border: 1px solid color-mix(in srgb, var(--share-colour) 50%, transparent); opacity: 0.85; }
  .share-indicator-button[data-state="off"] { --share-colour: var(--muted, #8a8a8a); border-color: transparent; opacity: 0.7; }
  .share-indicator-button[data-state="party"] { --share-colour: var(--party); }
  .share-indicator-text { font-size: 0.75rem; }
  .share-indicator-button:hover { opacity: 1; }
  :global(footer.player > .now-playing > .share-indicator-button[data-place="inline"]) { position: relative !important; order: 2; flex: none; margin-left: 6px; }
  .party-toasts { position: fixed; right: 1rem; bottom: 1rem; z-index: 300; display: grid; gap: 0.4rem; }
  .party-toast { padding: 0.5rem 0.8rem; border-radius: var(--preset-corner, 8px); background: var(--panel, #1c1c1c); color: var(--text, #eee); border: 1px solid #e879f9; font-size: 0.85rem; box-shadow: 0 6px 20px rgba(0,0,0,.4); }
</style>
