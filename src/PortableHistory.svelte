<script lang="ts">
  import { copyText as copyToClipboard } from "./lib/copy-text";
  import Dialog from "./Dialog.svelte";
  import { saveTextFile } from "./lib/save-text-file";
  import { inAndroidApp } from "./lib/android-app";
  import { untrack } from "svelte";
  type Call = <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
  type Preview = { entryCount: number; identityPlaceholders: number; searchLinks: number; excludedPrivateFields: string[]; /** A long history needs several files. */ fileCount?: number; /** Marks exactly these plays. */ snapshot?: string };
  let { call, includeYtdlpSearchDefault = false, onClose = () => {} }: { call: Call; includeYtdlpSearchDefault?: boolean; onClose?: () => void } = $props();
  let includeHistoryDates = $state(false);
  let includeYtdlpSearch = $state(untrack(() => includeYtdlpSearchDefault));
  let preview = $state<Preview | null>(null);
  let busy = $state(false);
  let message = $state("");
  // A browser never says whether a download arrived, so each part of a long history can also be asked for alone.
  let parts = $state<{ chosen: ReturnType<typeof options>; files: number; snapshot?: string } | null>(null);
  const options = () => ({ purpose: "history", includeYtdlpSearch, includeNotes: false, includeTags: false, includeRatings: false, includeHistoryDates });

  const reason = (error: unknown) => error instanceof Error ? error.message : String(error);

  async function loadPreview(): Promise<Preview | null> {
    busy = true; message = "";
    try {
      preview = await call<Preview>("preview_history_playlist_export", { options: options() });
      return preview;
    } catch (error) { message = reason(error); return null; }
    finally { busy = false; }
  }

  async function savePart(chosen: ReturnType<typeof options>, file: number, files: number, snapshot?: string): Promise<string | null> {
    const text = await call<string>("render_history_playlist_export", { options: chosen, ...files > 1 ? { file, snapshot } : {} });
    return saveTextFile(`Listening History${files > 1 ? ` ${file} of ${files}` : ""}.m3u8`, text, "audio/x-mpegurl;charset=utf-8");
  }

  async function saveOnePart(file: number) {
    if (!parts) return;
    busy = true; message = "";
    try {
      if (await savePart(parts.chosen, file, parts.files, parts.snapshot) !== null) message = `Download of file ${file} of ${parts.files} started.`;
    } catch (error) { message = reason(error); }
    finally { busy = false; }
  }

  async function createFile() {
    busy = true; message = ""; parts = null;
    try {
      // One export, one choice: a box ticked meanwhile counts for the next one.
      const chosen = options();
      const counted = await call<Preview>("preview_history_playlist_export", { options: chosen });
      preview = counted;
      const files = counted.fileCount ?? 1;
      for (let file = 1; file <= files; file++) {
        const saved = await savePart(chosen, file, files, counted.snapshot);
        if (saved === null) { message = file > 1 ? `Only ${file - 1} of ${files} files were saved. The older plays are missing.` : ""; return; }
      }
      if (files > 1 && !inAndroidApp()) {
        parts = { chosen, files, snapshot: counted.snapshot };
        message = `Started ${files} downloads. Your browser may have blocked some: check that you have all ${files} files, or save each one below.`;
      } else message = files > 1 ? `Listening history saved as ${files} playlist files.` : "Listening history saved as a playlist file.";
    } catch (error) { message = reason(error); }
    finally { busy = false; }
  }

  async function copyText() {
    busy = true; message = "";
    try {
      preview = await call<Preview>("preview_history_playlist_export", { options: options() });
      if ((preview.fileCount ?? 1) > 1) { message = "This history is too long to copy. Save it as playlist files instead."; return; }
      const text = await call<string>("render_history_playlist_export", { options: options() });
      await copyToClipboard(text);
      message = "Playlist text copied to clipboard.";
    } catch (error) { message = reason(error); }
    finally { busy = false; }
  }
</script>

  <Dialog class="portable-history-dialog" size="md" outside title="Export listening history" {onClose}>
    <p>Save the ordered track list from your listening history. Music files aren’t included.</p>
    <p>Repeat plays are kept. {#if includeHistoryDates}Listening dates are included in this file.{:else}Listening dates are left out by default.{/if}</p>
    <div class="actions"><button class="primary" disabled={busy} onclick={() => void createFile()}>Save playlist file</button></div>
    {#if parts}<div class="parts">{#each { length: parts.files }, index}<button disabled={busy} onclick={() => void saveOnePart(index + 1)}>Save file {index + 1} of {parts.files}</button>{/each}</div>{/if}
    {#if preview}<section class="preview" aria-label="Export preview"><strong>{preview.entryCount} tracks{(preview.fileCount ?? 1) > 1 ? ` in ${preview.fileCount} files` : ""}</strong>{#if preview.identityPlaceholders}<span>{preview.identityPlaceholders} {preview.identityPlaceholders === 1 ? "track needs" : "tracks need"} a playable link. Burrata can match them when imported.</span>{/if}</section>{/if}
    <details class="advanced"><summary>Advanced export options</summary>
      <p>Add optional search links, include listening dates, or copy the playlist text.</p>
      <label class="check-row"><input type="checkbox" aria-label="Include search links for this export" bind:checked={includeYtdlpSearch} onchange={() => { preview = null; parts = null; }} /><span>Add optional search links</span></label>
      <label class="check-row"><input type="checkbox" aria-label="Include listening dates" bind:checked={includeHistoryDates} onchange={() => { preview = null; parts = null; }} /><span>Include listening dates</span></label>
      <button disabled={busy} onclick={() => void copyText()}>Copy playlist file contents</button>
      <p>Copies the playlist text to your clipboard for pasting into a compatible app.</p>
      <button disabled={busy} onclick={() => void loadPreview()}>Update preview</button>
      {#if preview}<details class="privacy-details"><summary>Technical privacy details</summary><p>Fields excluded: {preview.excludedPrivateFields.join(", ") || "none"}.</p></details>{/if}
    </details>
    {#if message}<p role="status">{message}</p>{/if}
  </Dialog>

<style>
  .actions { display:flex; justify-content:flex-start; margin:18px 0 12px; }
  .primary { background:var(--accent,#7aa2ff); color: var(--accent-ink); font-weight:650; }
  .parts { display:flex; flex-wrap:wrap; gap:8px; margin:0 0 12px; }
  .preview { display:grid; gap:4px; margin:12px 0 18px; padding:12px; border:1px solid var(--line,#444); border-radius:var(--preset-corner, 8px); }
  .preview span { color:var(--muted); font-size:.9rem; }
  .advanced,.privacy-details { border-top:1px solid var(--line,#444); padding-top:12px; margin-top:12px; }
  summary { cursor:pointer; font-weight:600; }
  .check-row { display:flex; align-items:center; gap:10px; margin:12px 0; }
  .check-row input[type="checkbox"] { width:18px; height:18px; min-height:18px; flex:none; margin:0; }
  .check-row span { flex:1; }
</style>
