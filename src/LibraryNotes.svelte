<script lang="ts">
  import { isPhone } from "./lib/phone.svelte";
  const phone = $derived(isPhone());
  import EmptyState from "./EmptyState.svelte";
  import PageError from "./PageError.svelte";
  import { autoPage } from "./lib/auto-page";
  import { onMount, type Snippet } from "svelte";
  import NoteBody from "./NoteBody.svelte";
  import ListRow from "./ListRow.svelte";
  import ListCount from "./ListCount.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import MenuIcon from "./MenuIcon.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import ListHeader from "./ListHeader.svelte";
  import ListStatusLine from "./ListStatusLine.svelte";
  import { isRemoved, removeWithUndo } from "./lib/undo-removal.svelte";
  import { loadState, type ListFilterSpec } from "./lib/list-filters";
  import { LEVEL_LABEL, NOTES_CHANGED_EVENT, listNotes, removeNote, type Note, type NoteKind } from "./lib/notes";

  let { query = "", onQuery, mobileListActions }: { query?: string; onQuery: (query: string) => void; mobileListActions?: Snippet } = $props();

  const KIND_FILTERS: { value: "" | NoteKind; label: string }[] = [
    { value: "", label: "All notes" },
    { value: "track", label: "Tracks" },
    { value: "album", label: "Albums" },
    { value: "artist", label: "Artists" },
    { value: "playlist", label: "Playlists" },
    { value: "playlist_entry", label: "Playlist entries" },
    { value: "work", label: "Works" },
    { value: "work_recording", label: "Work recordings" },
  ];
  const SPEC: ListFilterSpec = { id: "notes", extras: [{ id: "kind", label: "Note type", section: "type", none: "", choices: KIND_FILTERS.map(filter => ({ id: filter.value, label: filter.label })) }] };
  let filterState = $state(loadState(SPEC));
  const kind = $derived((filterState.extras.kind ?? "") as "" | NoteKind);
  const pageSize = 50;
  let items = $state<Note[]>([]);
  let total = $state(0);
  let nextCursor = $state<string | null>(null);
  let loading = $state(false);
  let error = $state("");
  let generation = 0;

  async function load(append = false) {
    const request = ++generation;
    loading = true; error = "";
    try {
      const page = await listNotes({ ...(kind ? { kind } : {}), ...(query.trim() ? { query: query.trim() } : {}), limit: pageSize, ...(append && nextCursor ? { cursor: nextCursor } : {}) });
      if (request !== generation) return;
      const received = Array.isArray(page?.notes) ? page.notes : [];
      items = append ? [...items, ...received] : received;
      total = typeof page?.total === "number" ? page.total : items.length;
      nextCursor = page?.nextCursor ?? null;
    } catch (reason) {
      if (request === generation) error = reason instanceof Error ? reason.message : String(reason);
    } finally {
      if (request === generation) loading = false;
    }
  }
  $effect(() => {
    void kind; const text = query;
    const timer = setTimeout(() => void load(), import.meta.env.MODE === "test" ? 0 : 200);
    return () => { clearTimeout(timer); generation++; void text; };
  });
  onMount(() => {
    const refresh = () => void load();
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => window.removeEventListener(NOTES_CHANGED_EVENT, refresh);
  });
  let menu = $state<{ note: Note; x: number; y: number } | null>(null);
  const titleOf = (note: Note) => note.targetLabel || "Untitled target";
  const edit = (note: Note) => openNoteEditor({ target: { kind: note.targetKind, label: note.targetLabel || LEVEL_LABEL[note.targetKind], args: { targetKey: note.targetKey } } });
  const removalKey = (note: Note) => `note:${JSON.stringify({ kind: note.targetKind, targetKey: note.targetKey })}`;
  const shown = $derived(items.filter(note => !isRemoved(removalKey(note))));
  const remove = (note: Note) => removeWithUndo({ key: removalKey(note), message: "Deleted note.", name: "the note", approval: { tools: ["delete_note"], target: { kind: note.targetKind, targetKey: note.targetKey } },
    commit: () => removeNote({ kind: note.targetKind, targetKey: note.targetKey }) });
</script>

{#if menu}
  {@const current = menu}
  <ActionMenu role="menu" label={`Actions for the note on ${titleOf(current.note)}`} anchor={current} onClose={() => { menu = null; }}>
    <button role="menuitem" onclick={() => { edit(current.note); menu = null; }}>Edit</button>
    <button role="menuitem" class="danger" onclick={() => { remove(current.note); menu = null; }}>Delete</button>
  </ActionMenu>
{/if}

<section class="library-notes" aria-label="Notes">
  <div class="controls">
    <ListHeader dock bind:value={() => query, onQuery} ariaLabel="Filter notes" listName="notes" spec={SPEC} bind:filter={filterState} resultCount={items.length || !(loading || error) ? total : undefined} noun="note" trailing={mobileListActions} />
    {#if (items.length || !(loading || error)) && (!phone || query || items.length !== total)}<ListCount shown={items.length} {total} noun="note" />{/if}
  </div>
  <ListStatusLine spec={SPEC} bind:filter={filterState} shown={total} noun="note" />
  {#if error}<PageError message={error} onRetry={() => void load()} />{/if}
  {#if loading && !items.length}<p role="status">Loading notes…</p>{/if}
  {#if !loading && !error && !items.length}
    {#if query.trim() || kind}<EmptyState icon="search" title="No notes match this filter" />{:else}<EmptyState icon="note" title="No notes yet" hint="Use a track's ⋯ menu and choose Add note…" />{/if}
  {/if}
  <ul>
    {#each shown as note (note.id)}
      <li>
        <ListRow title={titleOf(note)} label={`Open the note on ${titleOf(note)}`} onclick={() => edit(note)}
          onmenu={point => { menu = { note, x: point.x, y: point.y }; }} menuLabel={`Actions for the note on ${titleOf(note)}`}>
          {#snippet art()}<MenuIcon name="note" />{/snippet}
          {#snippet subtitleEnd()}<span class={`kind kind-${note.targetKind}`}>{LEVEL_LABEL[note.targetKind]}</span>{/snippet}
        </ListRow>
        <div class="note-text"><NoteBody body={note.body} /></div>
      </li>
    {/each}
  </ul>
  {#if nextCursor}<button use:autoPage={{key:`${nextCursor}:${items.length}`,enabled:!loading,onMore:() => load(true)}} disabled={loading} onclick={() => void load(true)}>Load more</button>{/if}
</section>

<style>
  .library-notes{display:flex;flex-direction:column;gap:.75rem;min-width:0}
  .controls{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}
  .controls :global(.list-filter input){min-width:160px;flex:0 1 360px}
  .controls :global(.list-count){padding-block:0}
  .kind{color:var(--muted)}
  .kind-track { color: var(--warning); }
  .kind-playlist_entry { color: var(--cat-4); }
  .kind-album { color: var(--cat-1); }
  .kind-artist { color: var(--cat-5); }
  .kind-work,.kind-work_recording { color: var(--cat-6); }
  ul{list-style:none;margin:0;padding:0;display:flex;flex-direction:column}
  li{border-bottom:1px solid var(--line)}
  /* The note's whole text, with its links, sits under the shared row, level with the row's title. */
  li :global(.phone-row::after){display:none}
  .note-text{padding:0 .4rem .5rem 60px;font-size:13px}
</style>
