<script lang="ts">
  import EmptyState from "./EmptyState.svelte";
  import PageError from "./PageError.svelte";
  import { autoPage } from "./lib/auto-page";
  import { onMount, type Snippet } from "svelte";
  import NoteBody from "./NoteBody.svelte";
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
  const edit = (note: Note) => openNoteEditor({ target: { kind: note.targetKind, label: note.targetLabel || LEVEL_LABEL[note.targetKind], args: { targetKey: note.targetKey } } });
  const removalKey = (note: Note) => `note:${JSON.stringify({ kind: note.targetKind, targetKey: note.targetKey })}`;
  const shown = $derived(items.filter(note => !isRemoved(removalKey(note))));
  const remove = (note: Note) => removeWithUndo({ key: removalKey(note), message: "Deleted note.", name: "the note", approval: { tools: ["delete_note"], target: { kind: note.targetKind, targetKey: note.targetKey } },
    commit: () => removeNote({ kind: note.targetKind, targetKey: note.targetKey }),
    onError: reason => { error = reason instanceof Error ? reason.message : String(reason); } });
</script>

<section class="library-notes" aria-label="Notes">
  <div class="controls">
    <ListHeader dock bind:value={() => query, onQuery} ariaLabel="Filter notes" listName="notes" spec={SPEC} bind:filter={filterState} resultCount={items.length || !(loading || error) ? total : undefined} noun="note" trailing={mobileListActions} />
    {#if items.length || !(loading || error)}<small>{items.length} of {total} notes</small>{/if}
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
        <header>
          <span class={`kind kind-${note.targetKind}`}>{LEVEL_LABEL[note.targetKind]}</span>
          <strong title={note.targetLabel}>{note.targetLabel || "Untitled target"}</strong>
          <span class="actions">
            <button type="button" onclick={() => edit(note)}>Edit</button>
            <button type="button" class="danger" onclick={() => remove(note)}>Delete</button>
          </span>
        </header>
        <NoteBody body={note.body} />
      </li>
    {/each}
  </ul>
  {#if nextCursor}<button use:autoPage={{key:`${nextCursor}:${items.length}`,enabled:!loading,onMore:() => load(true)}} disabled={loading} onclick={() => void load(true)}>Load more</button>{/if}
</section>

<style>
  .library-notes{display:flex;flex-direction:column;gap:.75rem;min-width:0}
  .controls{display:flex;flex-wrap:wrap;align-items:center;gap:.5rem}
  .controls :global(.list-filter input){min-width:160px;flex:0 1 360px}
  .controls small{color:var(--muted)}
  ul{list-style:none;margin:0;padding:0;display:flex;flex-direction:column}
  li{padding:.5rem .4rem;border-bottom:1px solid var(--line)}
  li:hover{background:color-mix(in srgb,var(--raised) 72%,transparent)}
  /* padding: the app-wide page-header rule must not indent a note's heading away from its text. */
  header{display:flex;align-items:baseline;gap:.6rem;min-width:0;margin-bottom:.2rem;padding:0;font-size:13px}
  header strong{min-width:0;flex:1 1 auto;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
  .kind{flex:none;padding:0 6px;border:1px solid var(--line);border-radius:999px;font-size:11px;color:var(--muted)}
  .kind-track { color: var(--warning); }
  .kind-playlist_entry { color: color-mix(in srgb, var(--text) 55%, #4a90e2); }
  .kind-album { color: color-mix(in srgb, var(--text) 55%, #3fb8a8); }
  .kind-artist { color: color-mix(in srgb, var(--text) 55%, #c77dd6); }
  .kind-work,.kind-work_recording { color: color-mix(in srgb, var(--text) 55%, #d6a05a); }
  .actions{display:flex;gap:.25rem;flex:none}
  /* The same ghost buttons as every other row action; only Delete tints its label. */
  .actions button{min-height:32px;padding:0 10px;border:0;background:transparent;color:var(--text);font-size:12px;cursor:pointer}
  .actions button:hover{background:var(--raised)}
  .actions .danger{color:var(--danger,#e79a93)}
  /* Phone: Edit/Delete are real touch targets. */
  @media (max-width: PHONE_MAX_WIDTH){
    /* One line: type chip, title (cut with an ellipsis), Edit / Delete inline (about 60px per note instead of 130px). */
    header{flex-wrap:nowrap;align-items:center}
    header strong{flex:1 1 0}
    .actions{margin-inline-start:auto;gap:0}
    .actions button{min-width:44px;min-height:44px;padding:0 8px}
  }
</style>
