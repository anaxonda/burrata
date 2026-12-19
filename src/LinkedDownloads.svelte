<script lang="ts">
  import { downloadLink as link, linkedPhase, linkedSteps, linkCall } from "./lib/download-link.svelte";
  import { PHASE_LABELS } from "./lib/server-download-phase";
  import type { Track } from "./lib/types";
  let { play }: { play?: (track: Track) => void } = $props();
  async function resolve(operationId: string, action: "importNow" | "keepWaiting" | "importRecognized") {
    try {
      await linkCall("resolve", { operationId, action });
    } catch (failure) {
      link.error = failure instanceof Error ? failure.message : String(failure);
    }
    await link.refresh();
  }
</script>

{#if link.profile.paired}
  <section aria-label="Linked server downloads">
    <h3>On {link.profile.name} <button onclick={() => void link.refresh()}>Refresh</button></h3>
    {#if link.error}<p role="alert">{link.error}</p>{/if}
    {#if link.scanNote}<p>{link.scanNote}</p>{/if}
    {#each link.operations as op (op.operationId)}
      {@const matches = op.tracks.map(t => link.located.get(JSON.stringify(t.recording))).filter((t): t is Track => !!t)}
      {@const partial = op.tracks.find(t => typeof t.importPartial === "number" && !t.importDone)?.importPartial}
      {@const phase = linkedPhase(op, matches.length)}
      <article>
        <strong>{op.name}</strong> · <span role="status">{PHASE_LABELS[phase]}</span>
        <ol class="steps" aria-label="Download steps">{#each linkedSteps(phase) as step (step.label)}<li data-state={step.state}>{step.label}</li>{/each}</ol>
        {#if phase === "downloading"}
          <progress max={op.counts.requested * 100} value={op.tracks.reduce((n,t) => n + (t.job?.progress ?? 0), 0)}></progress>
        {/if}
        {#if op.counts.requested > 1}<small>{op.counts.completed}/{op.counts.requested} downloaded · {Math.max(matches.length, op.tracks.filter(t => t.importDone && t.jellyfin === "verified").length)} in Jellyfin</small>{/if}
        {#if op.albumImport?.decisionNeeded}
          <p>{op.albumImport.ready} of {op.albumImport.total} ready, {op.albumImport.waiting} still waiting on slow sources.
            <button onclick={() => void resolve(op.operationId, "importNow")}>Import now</button>
            <button onclick={() => void resolve(op.operationId, "keepWaiting")}>Keep waiting</button></p>
        {/if}
        {#if typeof partial === "number"}
          <p>Lidarr needs the whole album. {partial} of {op.counts.requested} ready.
            <button onclick={() => void resolve(op.operationId, "importRecognized")}>Import these {partial}</button>
            <button onclick={() => void link.refresh()}>Keep waiting</button></p>
        {:else if op.tracks.some(t => t.importStatus === "failed")}<p>Library handoff failed. Check the server’s Downloads and library settings.</p>
        {:else if phase === "failed" || phase === "partial"}<p>{op.tracks.some(t => t.reasonCode === "invalidDirectory") ? "The server download folder is configured incorrectly. Ask its owner to check the download settings." : op.tracks.some(t => t.reasonCode === "soulseekDown") ? "The server lost its Soulseek connection. Retry in a minute." : op.tracks.some(t => t.reasonCode === "noSource") ? "Soulseek has no suitable source for this track right now. Try again later." : op.tracks.some(t => t.reasonCode === "timeout") ? "A Soulseek peer did not answer in time. Try again." : "Some tracks could not download. Check Soulseek connectivity and source availability."}</p>
        {:else if phase === "importing"}
          <p>{op.tracks.some(t => !t.importDone) ? "Waiting for the server library" : op.tracks.some(t => t.jellyfin === "failed" || t.jellyfin === "disabled") ? "Jellyfin scan unavailable. Check the server connector." : "Waiting for Jellyfin scan"}</p>
        {/if}
        {#if op.counts.requested > 1 && op.counts.requested > op.counts.completed && op.counts.completed > 0 && op.tracks.every(t => !t.job || t.importDone)}<p>{op.counts.completed} of {op.counts.requested} imported</p>{/if}
        {#if play}{#each matches as track}<button onclick={() => play?.(track)}>Play {track.title}</button>{/each}{/if}
      </article>
    {:else}{#if !link.error}<p>No server downloads yet.</p>{/if}{/each}
  </section>
{/if}
<style>
  section { padding: 10px 12px; border-bottom: 1px solid var(--line); }
  article { margin: 8px 0; font-size: 13px; }
  small, progress { display: block; margin-top: 4px; }
  p { color: var(--muted); margin: 4px 0; }
  .steps { display: flex; flex-wrap: wrap; gap: 4px 10px; margin: 4px 0; padding: 0; list-style: none; font-size: 11px; color: var(--muted); }
  .steps li::before { content: "○ "; }
  .steps li[data-state="done"]::before { content: "✓ "; color: var(--accent); }
  .steps li[data-state="current"] { color: var(--text); font-weight: 650; }
  .steps li[data-state="current"]::before { content: "● "; color: var(--accent); }
  .steps li[data-state="failed"] { color: var(--danger, #f99b82); }
</style>
