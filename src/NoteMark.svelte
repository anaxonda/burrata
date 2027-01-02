<script lang="ts">
  import { dismissable } from "./lib/dismiss";
  import NoteBody from "./NoteBody.svelte";
  import { openNoteEditor } from "./lib/note-editor";
  import { isVersionNote, MARKER_GLYPH, MARKER_LABEL, NOTES_CHANGED_EVENT, noteLevelOf, noteStack, type MarkerKind, type Note } from "./lib/notes";
  import type { Track } from "./lib/types";
  import { onMount } from "svelte";

  let { kind, track, playlistId = null, position = null }: {
    kind: MarkerKind;
    track: Track;
    playlistId?: string | null;
    /** 0-based row position in the playlist, for entry notes. */
    position?: number | null;
  } = $props();

  let open = $state(false);
  let notes = $state<Note[]>([]);
  let failed = $state(false);
  let button = $state<HTMLButtonElement>();
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  /** Opened by a click: stays until Escape, another click or an outside click (hover-opened popovers close on leave). */
  let pinned = false;
  let wrap = $state<HTMLElement>();
  let place = $state({ left: 8, top: 8 });
  const popoverId = $props.id();

  async function load() {
    failed = false;
    try {
      const args: Record<string, unknown> = { trackId: track.id };
      if (playlistId && position !== null && position >= 0) { args.playlistId = playlistId; args.position = position; }
      notes = (await noteStack(args)).notes;
    } catch { failed = true; }
  }
  function show() {
    if (!button) return;
    const rect = button.getBoundingClientRect();
    place = { left: Math.max(8, Math.min(rect.left, window.innerWidth - 328)), top: Math.min(rect.bottom + 4, window.innerHeight - 160) };
    open = true;
    void load();
  }
  const close = () => { clearTimeout(hoverTimer); clearTimeout(closeTimer); open = false; pinned = false; };
  $effect(() => {
    if (!open || !pinned || !wrap) return;
    return dismissable(wrap, { onDismiss: close, restoreFocus: () => button }).destroy;
  });
  onMount(() => {
    const refresh = () => { if (open) void load(); };
    window.addEventListener(NOTES_CHANGED_EVENT, refresh);
    return () => { window.removeEventListener(NOTES_CHANGED_EVENT, refresh); clearTimeout(hoverTimer); clearTimeout(closeTimer); };
  });
</script>

<span bind:this={wrap} class="note-mark-wrap" role="presentation" onmouseenter={() => { clearTimeout(closeTimer); if (!open) hoverTimer = setTimeout(show, 250); }} onmouseleave={() => { clearTimeout(hoverTimer); if (open && !pinned) closeTimer = setTimeout(close, 250); }}>
  <button bind:this={button} type="button" class={`note-mark note-${kind}`} aria-label={MARKER_LABEL[kind]} aria-expanded={open} aria-controls={open ? popoverId : undefined}
    onclick={(event) => { event.stopPropagation(); clearTimeout(hoverTimer); if (open && pinned) close(); else { if (!open) show(); pinned = true; } }}>{MARKER_GLYPH[kind]}</button>
  {#if open}
    <div id={popoverId} class="note-popover" role="dialog" aria-label="Notes" tabindex="-1" style:left={`${place.left}px`} style:top={`${place.top}px`}
      onkeydown={(event) => { if (event.key === "Escape") { event.stopPropagation(); close(); button?.focus(); } }}>
      {#if failed}<p>Could not load notes.</p>
      {:else if !notes.length}<p>No notes.</p>{/if}
      {#each notes as note (note.id)}
        <section class:focus={kind === "version" ? isVersionNote(note) : note.targetKind === (kind === "entry" ? "playlist_entry" : kind) && !isVersionNote(note)}>
          <header><strong>{note.level}</strong><button type="button" class="note-edit" onclick={() => { close(); openNoteEditor({ track, playlistId, position, initialKind: noteLevelOf(note) }); }}>Edit</button></header>
          <NoteBody body={note.body} />
        </section>
      {/each}
    </div>
  {/if}
</span>

<style>
  .note-mark-wrap{display:inline-block}
  .note-mark{display:inline-grid;place-items:center;min-width:14px;height:14px;margin:0 3px;padding:0;border:0;background:transparent;font-size:11px;line-height:1;cursor:pointer;vertical-align:baseline}
  .note-track{color:var(--note)}
  .note-entry{color:var(--cat-4)}
  .note-version{color:var(--cat-6);font-size:9px}
  .note-album{color:var(--cat-1);font-size:8px}
  .note-artist{color:var(--cat-5);font-size:8px}
  .note-mark:hover,.note-mark:focus-visible{filter:brightness(1.25)}
  .note-popover{position:fixed;z-index:60;width:320px;max-height:280px;overflow:auto;padding:10px 12px;border:1px solid var(--line);border-radius:var(--preset-corner, 10px);background:var(--surface);color:var(--text);box-shadow:0 8px 28px rgba(0,0,0,.35);text-align:left;font-weight:400}
  .note-popover p{margin:0;font-size:12px;color:var(--muted)}
  .note-popover section{padding:6px 0;border-top:1px solid var(--line)}
  .note-popover section:first-child{border-top:0;padding-top:0}
  .note-popover section.focus{background:color-mix(in srgb,var(--accent) 8%,transparent)}
  .note-popover header{display:flex;justify-content:space-between;align-items:center;margin-bottom:3px;font-size:11px;color:var(--muted)}
  .note-edit{padding:0 4px;border:0;background:transparent;color:var(--accent);font-size:11px;cursor:pointer}
</style>
