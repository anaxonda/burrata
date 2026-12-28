<script lang="ts">
  import Dialog from "./Dialog.svelte";
  import { findAlbumSources, setAlbumSource, type AlbumSourceRequest, type AlbumSourceRow, type AlbumSources } from "./lib/album-source";
  import { cleanErrorText } from "./lib/not-shared";

  /** What an album's songs without a source of their own play from. */
  let { request, call, onClose, onChosen = () => {} }: {
    request: AlbumSourceRequest;
    call: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    onClose: () => void; /** Chosen for a song that just failed: it can play now. */ onChosen?: (trackId: string) => void;
  } = $props();
  let found = $state.raw<AlbumSources | null>(null), used = $state<string | null>(null), chosen = $state<string | null>(null);
  let busy = $state(false), error = $state("");
  const text = (reason: unknown) => cleanErrorText(reason instanceof Error ? reason.message : String(reason));

  $effect(() => {
    const { trackId } = request;
    let current = true;
    found = null; error = "";
    findAlbumSources(call, trackId)
      .then(answer => { if (current) { found = answer; chosen = answer.chosen ?? null; used = chosen ?? answer.used ?? null; } })
      .catch(reason => { if (current) error = text(reason); });
    return () => { current = false; };
  });

  async function decide(source: AlbumSourceRow, decision: "choose" | "clear") {
    if (busy) return;
    busy = true; error = "";
    try {
      await setAlbumSource(call, request.trackId, source.id, decision);
      used = chosen = decision === "choose" ? source.id : null;
      if (used && request.failed) { onChosen(request.trackId); onClose(); }
    } catch (reason) { error = text(reason); } finally { busy = false; }
  }
  const detail = (source: AlbumSourceRow) => [
    source.kind === "playlist" ? `YouTube playlist · ${source.matched} of ${found!.songs} songs${source.sure ? "" : " · please check"}` : "Full album video",
    source.owner, request.failed && source.kind === "playlist" && source.songVideo ? `this song: ${source.songVideo}` : "",
  ].filter(Boolean).join(" · ");
</script>

<Dialog title="Choose a source" subtitle={found?.title ? `For songs of ${found.title} that Burrata found no source for` : "For songs that Burrata found no source for"} {onClose} outside>
  {#if !found && !error}<p class="state" role="status">Looking on YouTube…</p>
  {:else if found && !found.sources.length}<p class="state" role="status">No playlist or video of this album was found.</p>
  {:else if found}<ul class="sources">
    {#each found.sources as source (source.id)}
      <li>
        <div class="about"><strong>{source.title}</strong><small>{detail(source)}</small></div>
        <div class="actions">
          {#if used === source.id}<span class="in-use">In use</span>{#if chosen === source.id}<button type="button" disabled={busy} onclick={() => void decide(source, "clear")}>Undo</button>{/if}
          {:else}<button type="button" disabled={busy} aria-label={`Use ${source.title}`} onclick={() => void decide(source, "choose")}>Use</button>{/if}
        </div>
      </li>
    {/each}
  </ul>{/if}
  {#if error}<p class="state error" role="alert">{error}</p>{/if}
</Dialog>

<style>
  ul { margin: 0; padding: 0; list-style: none; }
  /* The text keeps a readable width; actions that leave less room than that go below it. */
  li { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; padding: 10px 0; border-top: 1px solid var(--line); }
  li:first-child { border-top: 0; }
  .about { flex: 1 1 11rem; min-width: min(11rem, 100%); }
  .actions { display: flex; flex: none; align-items: center; gap: 10px; margin-inline-start: auto; }
  strong { display: block; font-weight: 600; overflow-wrap: anywhere; }
  small, .state, .in-use { color: var(--muted); font-size: .85rem; }
  small { display: block; overflow-wrap: anywhere; }
  .error { color: var(--danger); }
  /* A phone sheet makes its buttons as wide as the sheet; these stand beside text. */
  :global(.phone .phone-actions) .sources .actions button { width: auto; margin-top: 0; }
</style>
