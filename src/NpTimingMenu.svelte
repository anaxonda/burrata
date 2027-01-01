<script lang="ts">
  import InfoPopover from "./InfoPopover.svelte";
  import TimingAdjust from "./TimingAdjust.svelte";
  import type { LyricsAdjustment } from "./lib/timing-menu";
  import type { ComponentProps } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import OutputDelayControl from "./OutputDelayControl.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";

  let { anchorRect = null, outputDelay = null, lyrics = null, onOpenLyrics, partyScreen, onMoreSettings, onClose }: {
    anchorRect?: MenuAnchorRect | null;
    onOpenLyrics?: () => void;
    lyrics?: LyricsAdjustment | null;
    outputDelay?: ComponentProps<typeof OutputDelayControl> | null;
    partyScreen?: { label: string; onOpen: () => void };
    onMoreSettings?: () => void; onClose: () => void;
  } = $props();
</script>

{#snippet lyricsSection()}
  {#if lyrics || onOpenLyrics}
    <section class="lyrics-timing">
      <header>
        <h3>Lyrics timing <small>only this song</small></h3>
        <InfoPopover label="Lyrics timing">Use this when only the lyrics are off. Moves the lyrics of this song, on every speaker; the speaker delay is already included. Words highlighted before they are sung? Tap +. After? Tap −.</InfoPopover>
      </header>
      {#if lyrics}
        <TimingAdjust adjustment={lyrics}>
        {#snippet action()}
        <button type="button" class="lyrics-align-action" onclick={() => {
          onClose();
          lyrics?.tap();
        }}>Tap along</button>
        {/snippet}
        </TimingAdjust>
      {:else}
        <button class="open-timing-lyrics" type="button" onclick={onOpenLyrics}>Open lyrics</button>
      {/if}
    </section>
  {/if}
{/snippet}

<!-- The lyrics panel scrolls automatically whenever the active line changes. -->
<ActionSheet dismissOnScroll={!lyrics} label="Timing and controls" title="Timing & controls" closeLabel="Close timing and controls" anchorRect={lyrics ? null : anchorRect} groups={[]} {onClose} class="np-display-menu timing-menu">
  {#snippet extra()}
    <div class="dm">
      {#if lyrics}<p class="current-lyric">{lyrics.line}</p>{/if}
      {#if outputDelay}
        <OutputDelayControl {...outputDelay} afterSpeaker={lyricsSection} />
      {:else}
        {@render lyricsSection()}
      {/if}
      {#if partyScreen || onMoreSettings}<div class="dm-foot">
        {#if partyScreen}<button type="button" class="dm-link" onclick={() => { partyScreen.onOpen(); onClose(); }}>{partyScreen.label}</button>{/if}
        {#if onMoreSettings}<button type="button" class="dm-link" onclick={() => { onMoreSettings(); onClose(); }}>More settings…</button>{/if}
      </div>{/if}
    </div>
  {/snippet}
</ActionSheet>

<style>
  .dm { display: grid; gap: 12px; padding: 6px 14px 12px; min-width: 0; max-width: 100%; box-sizing: border-box; }
  :global(.action-menu.np-display-menu) .dm { min-height:0; overflow-y:auto; overscroll-behavior:contain; align-content:start }
  /* Keep the active cue in the dialog's top layer, above both sheet layouts.
     Reserve the space between cues too so repeated taps stay on target. */
  .current-lyric {
    position:fixed; inset:max(8px,var(--sai-top,0px)) 0 auto; margin:auto; box-sizing:border-box;
    width:min(640px,calc(100vw - 24px)); max-height:18dvh; overflow:auto; overflow-wrap:anywhere;
    text-align:center; font-weight:600; font-size:clamp(18px,3vw,28px); padding:8px;
    background:var(--surface); border-radius:var(--preset-corner, 10px);
  }
  .current-lyric:empty { visibility:hidden }
  :global(.action-menu.timing-menu) { width:min(332px,calc(100vw - 16px)); max-width:calc(100vw - 16px) }
  :global(.action-menu.timing-menu:has(.current-lyric)) { right:12px; left:auto }
  :global(.action-menu.timing-menu:has(.current-lyric)::backdrop) { background:transparent; backdrop-filter:none }
  :global(.app-shell:has(.action-menu.timing-menu .current-lyric) .lyrics-panel.fullscreen) { padding-right:360px }
  :global(.action-menu) .current-lyric { display:none }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm)) { overflow:clip }
  .lyrics-align-action { width:auto !important; margin:0 !important }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.current-lyric)) { max-height:calc(77dvh - var(--sai-top,0px)) }
  header { display:flex; align-items:center; justify-content:space-between; padding:0; margin:0; height:32px }
  section button { min-height:44px }
  h3 small { color:var(--muted); font-weight:400 }
  section:first-child { border-top:0; padding-top:0 }
  :global(.phone-sheet-list) .dm { padding-inline:0 }
  :global(.action-menu.np-display-menu[open]) { display:flex; flex-direction:column; overflow:hidden }
  :global(.action-menu.np-display-menu > header) { flex:none }
  section { min-width:0; border-top:1px solid var(--line); padding-top:10px; display: grid; gap: 6px; }
  h3 { margin: 0; font-size: 13px; font-weight: 600; }
  .dm-foot { display: flex; flex-wrap: wrap; gap: 6px 18px; padding-top: 4px; border-top: 1px solid var(--line); }
  .dm-link { width: auto !important; background: transparent; border: 0; padding: 10px 0; min-height: 40px; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; text-underline-offset: .2em; }
  button:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
