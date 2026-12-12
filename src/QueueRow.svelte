<script lang="ts">
  /** One track row of a queue or result list: artwork, title, artist, who added it, and actions. Used by the party guest view. */
  import type { Snippet } from "svelte";
  import { playable } from "./lib/api";
  import { trackLine, type PartyTrack } from "./lib/party";
  let { track, addedBy = null, own = false, current = false, actions, testId }: {
    track: PartyTrack;
    addedBy?: string | null;
    /** Added by the person looking at the list: highlighted. */
    own?: boolean;
    current?: boolean;
    actions?: Snippet;
    testId?: string;
  } = $props();
</script>

<li class="queue-row" class:own class:current data-testid={testId}>
  {#if track.artworkUrl}<img src={playable(track.artworkUrl)} alt="" width="44" height="44" />{:else}<span class="art" aria-hidden="true">♫</span>{/if}
  <span class="copy">
    <strong class="line" title={trackLine(track)}>{track.title ?? "Unknown track"}</strong>
    <small class="line">{track.artist ?? ""}{#if addedBy} · <span data-testid="party-added-by" class="by">added by {addedBy}</span>{/if}</small>
  </span>
  {#if actions}<span class="actions">{@render actions()}</span>{/if}
</li>

<style>
  .queue-row { display: flex; align-items: center; gap: 0.6rem; min-height: 56px; padding: 6px 4px; box-sizing: border-box; border-radius: 8px; }
  .queue-row.own { background: color-mix(in srgb, #e879f9 14%, transparent); box-shadow: inset 3px 0 0 #e879f9; }
  .queue-row.current { font-weight: 600; }
  img, .art { flex: none; width: 44px; height: 44px; border-radius: 6px; object-fit: cover; display: grid; place-items: center; background: rgba(255,255,255,.08); }
  .copy { flex: 1; min-width: 0; display: grid; }
  .line { display: block; overflow: hidden; white-space: nowrap; -webkit-mask-image: linear-gradient(90deg, #000 calc(100% - 24px), transparent); mask-image: linear-gradient(90deg, #000 calc(100% - 24px), transparent); }
  small { opacity: 0.7; }
  .by { color: #e879f9; }
  .actions { display: flex; gap: 0.3rem; flex: none; }
</style>
