<script lang="ts">
  import { deduplicateTrackFiles, filePresence } from "./lib/library-availability";
  import type { LocalAsset } from "./lib/types";

  let { assets = [], onPreferred, onReplace, onLocate, onRedownload, onRemoveRecord, verifyPresence = false, preferredAssetId = null, compact = false }: {
    assets?: LocalAsset[];
    onPreferred?: (assetId: string) => void;
    onReplace?: (assetId: string) => void;
    onLocate?: (assetId: string) => void;
    onRedownload?: () => void;
    onRemoveRecord?: (assetId: string) => void;
    verifyPresence?: boolean;
    preferredAssetId?: string | null;
    compact?: boolean;
  } = $props();
  const checkingPresence = $derived(verifyPresence && assets.some(asset => "presence" in asset));
  const distinct = $derived(checkingPresence ? deduplicateTrackFiles(assets) : assets);
  const present = $derived(checkingPresence ? distinct.filter(asset => filePresence(asset) === "present") : distinct);
  const missing = $derived(checkingPresence ? distinct.filter(asset => filePresence(asset) === "missing") : []);
  const unverified = $derived(checkingPresence ? distinct.filter(asset => filePresence(asset) === "unverified") : []);
  function details(asset: LocalAsset) {
    const facts = asset as LocalAsset & { sizeBytes?: number; sampleRate?: number; channels?: number; bitDepth?: number; durationSeconds?: number; bitrateOrigin?: string };
    const parts = [asset.finalCodec?.toUpperCase() || "Audio"];
    const lossless = /^(flac|alac|wav|aiff|ape|wv|tta|pcm)$/i.test(asset.finalCodec ?? "") && !/(?:mp3|mpeg|aac|opus|vorbis|wma|lossy)/i.test(asset.sourceCodec ?? "");
    if (asset.finalBitrate && asset.finalBitrate > 0) parts.push(`${/(?:average|approx|estim)/i.test(facts.bitrateOrigin ?? "") ? "~" : ""}${Math.round(asset.finalBitrate)} kbps`);
    if (facts.sampleRate && facts.sampleRate > 0) parts.push(`${(facts.sampleRate / 1000).toFixed(facts.sampleRate % 1000 ? 1 : 0)} kHz`);
    if (facts.bitDepth && facts.bitDepth > 0 && lossless) parts.push(`${facts.bitDepth}-bit`);
    if (facts.channels && facts.channels > 0) parts.push(`${facts.channels} ch`);
    if (facts.durationSeconds && facts.durationSeconds > 0) parts.push(`${Math.floor(facts.durationSeconds / 60)}:${String(Math.floor(facts.durationSeconds % 60)).padStart(2, "0")}`);
    if (facts.sizeBytes && facts.sizeBytes > 0) parts.push(facts.sizeBytes >= 1_048_576 ? `${(facts.sizeBytes / 1_048_576).toFixed(1)} MB` : `${Math.round(facts.sizeBytes / 1024)} KB`);
    return parts.join(" · ");
  }
  /** A remote client never receives host paths, so the name may be missing. */
  function fileName(path: string | null | undefined) { if (!path) return "Audio file"; const parts=path.split(/[\\/]/).filter(Boolean); return parts[parts.length-1] || path; }
</script>

{#if present.length}
  <section class="track-files" class:compact aria-label="Files on this device">
    <header><div><h3>On this device</h3><span>{present.length} {present.length === 1 ? "file" : "files"}</span></div></header>
    {#each present as asset (asset.id)}
      <article class="file-row">
        <div class="file-copy"><strong title={fileName(asset.path)}>{fileName(asset.path)}</strong><span>{details(asset)}</span><small>{asset.processing === "complete" ? "Available" : asset.processing}</small></div>
        <div class="file-actions">
          {#if onPreferred}{#if asset.id === preferredAssetId}<button disabled aria-current="true">Current</button>{:else}<button onclick={() => onPreferred?.(asset.id)}>Use this file</button>{/if}{/if}
          {#if onReplace}<button class="replace" onclick={() => onReplace?.(asset.id)}>Replace</button>{/if}
        </div>
      </article>
    {/each}
  </section>
{/if}

{#if missing.length}
  <section class="track-files" class:compact aria-label="Previously downloaded files">
    <header><h3>Previously downloaded (no longer on disk)</h3></header>
    {#each missing as asset (asset.id)}
      <article class="file-row">
        <div class="file-copy"><strong title={fileName(asset.path)}>{fileName(asset.path)}</strong><span>{details(asset)}</span></div>
        <div class="file-actions">
          {#if onLocate}<button type="button" onclick={() => onLocate?.(asset.id)}>Locate</button>{/if}
          {#if onRedownload}<button type="button" onclick={onRedownload}>Re-download</button>{/if}
          {#if onRemoveRecord}<button type="button" class="danger" onclick={() => onRemoveRecord?.(asset.id)}>Remove record</button>{/if}
        </div>
      </article>
    {/each}
  </section>
{/if}
{#if unverified.length}<p role="status">Could not check {unverified.length} {unverified.length === 1 ? "file" : "files"} on this device.</p>{/if}

<style>
  .track-files{display:grid;gap:6px;min-width:0;padding:10px;border:1px solid var(--line);border-radius:var(--preset-corner, 10px);background:var(--raised);color:var(--text)}header{display:flex;align-items:center;justify-content:space-between}header>div{display:flex;align-items:baseline;gap:8px}h3{margin:0;font-size:12px}header span{color:var(--muted);font-size:10px}.file-row{display:flex;align-items:center;justify-content:space-between;gap:8px;min-width:0;padding-top:6px;border-top:1px solid var(--line)}.file-copy{display:grid;gap:3px;min-width:0}.file-copy strong{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:11px;font-weight:600}.file-copy span,.file-copy small{color:var(--muted);font-size:10px}.file-actions{display:flex;flex:0 0 auto;flex-wrap:wrap;justify-content:flex-end;gap:5px}.file-actions button{min-height:32px;padding:5px 8px;font-size:10px}.file-actions .replace{color:var(--accent)}.compact{padding:8px;border-radius:var(--preset-corner, 8px)}.compact h3{font-size:11px}.compact .file-copy span{font-size:9px}
  /* Current is also the status label for the selected file. */
  .file-actions button[aria-current="true"] { opacity: 1; color: var(--success); background: var(--surface); border-color: var(--line); cursor: default; }
</style>
