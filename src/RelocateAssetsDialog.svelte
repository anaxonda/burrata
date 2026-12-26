<script lang="ts">
  import { escapeLayer } from "./lib/dismiss";

  export type RelocateCandidate = {
    assetId: string;
    recordingId: string;
    artist: string;
    title: string;
    oldPath: string;
    newPath: string;
    sizeBytes: number;
    matchedBy: string;
  };
  export type RelocateAmbiguous = {
    assetId: string;
    recordingId: string;
    artist: string;
    title: string;
    oldPath: string;
    sizeBytes: number;
    candidatePaths: string[];
    reason: string;
  };
  export type RelocateNotFound = {
    assetId: string;
    recordingId: string;
    artist: string;
    title: string;
    oldPath: string;
    sizeBytes: number | null;
  };
  export type RelocateUnverifiable = {
    assetId: string;
    recordingId: string;
    artist: string;
    title: string;
    oldPath: string;
    sizeBytes: number | null;
    candidatePaths: string[];
    reason: string;
  };
  export type RelocateAssetsPreview = {
    oldRoot: string;
    newRoot: string;
    missingAssetCount: number;
    relinkable: RelocateCandidate[];
    ambiguous: RelocateAmbiguous[];
    unverifiable: RelocateUnverifiable[];
    notFound: RelocateNotFound[];
    scanTruncated: boolean;
  };

  let {
    preview,
    busy = false,
    onChooseFolder,
    onApply,
    onClose,
  }: {
    preview: RelocateAssetsPreview;
    busy?: boolean;
    onChooseFolder: () => void | Promise<void>;
    onApply: () => void | Promise<void>;
    onClose: () => void;
  } = $props();

  const previewCap = 25;
  const closeOnEscape = (node: HTMLElement) => ({ destroy: escapeLayer(() => node, () => onClose(), () => !busy) });
</script>

<div class="modal-backdrop" role="presentation" onclick={(event) => { if (event.target === event.currentTarget && !busy) onClose(); }}>
  <div
    class="modal relocate-assets-dialog"
    role="dialog"
    aria-modal="true"
    aria-labelledby="relocate-assets-title"
    use:closeOnEscape
  >
    <h2 id="relocate-assets-title">Relink moved folder</h2>
    <p class="relocate-roots">
      <span>From: <code>{preview.oldRoot}</code></span>
      <span>To: <code>{preview.newRoot}</code></span>
    </p>
    <p role="status" class="relocate-summary">
      {preview.relinkable.length} relinkable, {preview.ambiguous.length} ambiguous (skipped), {preview.unverifiable.length} unverifiable (skipped), {preview.notFound.length} not found.
    </p>
    {#if preview.scanTruncated}
      <p class="relocate-warning" role="status">
        Folder scan reached its bounded file limit; remaining files were marked not found.
      </p>
    {/if}

    {#if preview.relinkable.length > 0}
      <details open>
        <summary>Ready to relink ({preview.relinkable.length})</summary>
        <ul class="relocate-list">
          {#each preview.relinkable.slice(0, previewCap) as item (item.assetId)}
            <li>
              <strong>{item.artist ? `${item.artist} — ` : ""}{item.title}</strong>
              <span>{item.oldPath} → {item.newPath}</span>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if preview.ambiguous.length > 0}
      <details open>
        <summary>Ambiguous — skipped ({preview.ambiguous.length})</summary>
        <ul class="relocate-list">
          {#each preview.ambiguous.slice(0, previewCap) as item (item.assetId)}
            <li>
              <strong>{item.artist ? `${item.artist} — ` : ""}{item.title}</strong>
              <span>{item.reason} ({item.candidatePaths.length} matches)</span>
              <span>Matches: {item.candidatePaths.join(", ")}</span>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if preview.unverifiable.length > 0}
      <details open>
        <summary>Found but unverifiable — use Locate file in Track Info ({preview.unverifiable.length})</summary>
        <ul class="relocate-list">
          {#each preview.unverifiable.slice(0, previewCap) as item (item.assetId)}
            <li>
              <strong>{item.artist ? `${item.artist} — ` : ""}{item.title}</strong>
              <span>{item.reason}</span>
              <span>Found: {item.candidatePaths.join(", ")}</span>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    {#if preview.notFound.length > 0}
      <details>
        <summary>Not found ({preview.notFound.length})</summary>
        <ul class="relocate-list">
          {#each preview.notFound.slice(0, previewCap) as item (item.assetId)}
            <li>
              <strong>{item.artist ? `${item.artist} — ` : ""}{item.title}</strong>
              <span>{item.oldPath}</span>
            </li>
          {/each}
        </ul>
      </details>
    {/if}

    <div class="relocate-actions">
      <button type="button" disabled={busy} onclick={() => void onChooseFolder()}>Choose another folder…</button>
      <button type="button" disabled={busy} onclick={onClose}>Cancel</button>
      <button
        type="button"
        class="primary"
        disabled={busy || preview.relinkable.length === 0}
        onclick={() => void onApply()}
      >
        Apply relink ({preview.relinkable.length})
      </button>
    </div>
  </div>
</div>

<style>
  .relocate-assets-dialog { max-width: min(44rem, 94vw); display: grid; gap: .65rem; }
  .relocate-roots { display: grid; gap: .25rem; font-size: .9rem; overflow-wrap: anywhere; }
  .relocate-summary { margin: 0; font-weight: 600; }
  .relocate-warning { margin: 0; color: var(--muted); }
  .relocate-list { max-height: 12rem; overflow: auto; margin: .35rem 0 0; padding: 0; list-style: none; }
  .relocate-list li { display: grid; gap: .15rem; padding: .35rem 0; border-bottom: 1px solid var(--line); overflow-wrap: anywhere; font-size: .88rem; }
  .relocate-list li span { color: var(--muted); }
  .relocate-actions { display: flex; flex-wrap: wrap; gap: .5rem; justify-content: flex-end; margin-top: .25rem; }
</style>
