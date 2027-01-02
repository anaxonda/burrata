<script lang="ts">
  import MenuIcon from './MenuIcon.svelte';
  import { call as invoke } from './lib/api';
  import { webDevice } from './lib/web-device.svelte';
  import type { LibraryEntity } from './lib/library';
  let { name, provider, providerId, sourceUrl, artworkUrl, onError, call = invoke }: {
    name: string; provider: string; providerId: string; sourceUrl?: string | null; artworkUrl?: string | null;
    /** Where the page shows a failure itself, because this button sits in a menu that closes. Empty: no failure. */
    onError?: (message: string) => void;
    call?: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  } = $props();
  let saved = $state(false), busy = $state(false), error = $state('');
  let actionGeneration = 0;
  const id = $derived(`artist:ref:${provider}:${providerId}`);
  $effect(() => {
    const current = id;
    const generation = ++actionGeneration;
    saved = false; busy = false; error = '';
    let active = true;
    void call<LibraryEntity | null>('get_library_entity', { id: current }).then(entry => {
      if (active && current === id && generation === actionGeneration) saved = entry?.explicitlySaved ?? false;
    }).catch(() => {});
    return () => { active = false; };
  });
  async function toggle() {
    actionGeneration++;
    const current = id, wasSaved = saved;
    busy = true; error = ''; onError?.('');
    try {
      if (wasSaved) await call('remove_library_entity_save', { id: current });
      else {
        const entry: LibraryEntity = { id: current, kind: 'artist', name, artist: '', provider, providerId, sourceUrl, artworkUrl, explicitlySaved: true, trackCount: 0, albumCount: 0 };
        await call('save_library_artist', { entry });
      }
      if (current === id) saved = !wasSaved;
      window.dispatchEvent(new Event('library-changed'));
    } catch (reason) { if (current === id) { error = String(reason instanceof Error ? reason.message : reason); onError?.(error); } }
    finally { if (current === id) busy = false; }
  }
</script>
<!-- Saved artists live in the host's library, which refuses guests. -->
{#if !webDevice.active?.guest}
<button type="button" class="save-artist" class:saved disabled={busy} onclick={() => void toggle()}>
  <span class="save-icon" aria-hidden="true"><MenuIcon name={saved ? 'check' : 'plus'} /></span><span class="save-label">{busy ? 'Saving…' : saved ? 'Remove from Library' : 'Save to Library'}</span>
</button>
{#if error && !onError}<p role="alert">{error}</p>{/if}
{/if}

<style>
  .save-artist { display: inline-flex; align-items: center; justify-content: center; gap: .35rem; }
  .save-icon { display: grid; }
  .save-artist.saved { border-color: var(--accent); background: var(--accent); color: var(--accent-ink); }
  /* Narrow pane: Save becomes an icon button so Play, Shuffle, Save and the one more-actions button share a row. */
  @container artist-pane (max-width: 620px) {
    .save-artist { display: grid; place-items: center; width: 44px; height: 44px; padding: 0; border-radius: 50%; }
    .save-label { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  }
</style>
