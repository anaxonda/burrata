<script lang="ts">
  import OutputDelayControl from "./OutputDelayControl.svelte";
  import type { ComponentProps } from "svelte";
  /**
   * Now Playing "Display" menu: presets, background, cover, beat effects and layout in one place. Changes apply live (the parent owns the
   * state). Popover on desktop, bottom sheet on phones (ActionSheet). Fine-tuning (spin speed, latency, grid zoom) stays in Settings.
   */
  import ActionSheet from "./ActionSheet.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { cleanPresetName, MAX_PRESET_NAME, type NpDisplayConfig, type NpPreset } from "./lib/np-display";
  import type { CoverTintMode } from "./lib/cover-tint";
  import { stepSpinMultiplier, spinMultiplierLabel, SPIN_MULTIPLIERS } from "./lib/np-appearance";
  import type { BackgroundMovement, BeatStrength, GridPlacement, GridVertical } from "./lib/np-appearance";

  let { config, presets, activeId = null, canSideBySide = true, anchorRect = null, hideControls = true, onHideControls, spinMultiplier = 1, onSpinMultiplier, coverTint = "fullscreen", onCoverTint, latencyMs = 0, onLatency, outputDelay = null, beatInfo = null, onEnableLiveBpm, partyScreen, onChange, onApplyPreset, onSavePreset, onRenamePreset, onDeletePreset, onMoreSettings, onClose }: {
    config: NpDisplayConfig; presets: NpPreset[]; activeId?: string | null; canSideBySide?: boolean; anchorRect?: MenuAnchorRect | null;
    /** Auto-hide of the playback controls in the artwork view (a separate stored setting, not part of presets). */
    hideControls?: boolean; onHideControls?: (value: boolean) => void;
    /** Tint the player chrome with the cover colours (a device setting, not part of presets). */ coverTint?: CoverTintMode; onCoverTint?: (value: CoverTintMode) => void;
    /** Manual record speed: multiplier on the selected spin mode. */ spinMultiplier?: number; onSpinMultiplier?: (value: number) => void;
    /** Visual delay in ms (positive = beat effects later), the same stored offset as Settings → Beat latency offset. */
    latencyMs?: number; onLatency?: (ms: number) => void;
    /** Output delay of the current device (system report, measurement) shown above the fine adjustment. */
    outputDelay?: ComponentProps<typeof OutputDelayControl> | null;
    /** What drives Pulse and Ring for the playing track; the menu says so instead of silently doing nothing. */
    beatInfo?: { kind: "grid" | "live" | "tempo" | "analyzing" | "none"; bpm?: number | null; origin?: "library" | "stream" } | null; onEnableLiveBpm?: () => void;
    /** "Party screen" entry (starts a party when none is running). */
    partyScreen?: { label: string; onOpen: () => void };
    onChange: (patch: Partial<NpDisplayConfig>) => void;
    onApplyPreset: (id: string) => void; onSavePreset: (name: string) => void; onRenamePreset: (id: string, name: string) => void; onDeletePreset: (id: string) => void;
    onMoreSettings: () => void; onClose: () => void;
  } = $props();

  let naming = $state<"save" | "rename" | null>(null);
  let nameText = $state("");
  const active = $derived(presets.find(p => p.id === activeId) ?? null);
  const userActive = $derived(active && !active.builtin ? active : null);
  function startNaming(mode: "save" | "rename") { naming = mode; nameText = mode === "rename" ? userActive?.name ?? "" : ""; }
  function commitName() {
    const name = cleanPresetName(nameText);
    if (!name) return;
    if (naming === "save") onSavePreset(name); else if (userActive) onRenamePreset(userActive.id, name);
    naming = null; nameText = "";
  }
  function navigateSpin(event: KeyboardEvent & { currentTarget: HTMLButtonElement }) {
    const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
      : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    if (!step) return;
    event.preventDefault();
    const radios = [...event.currentTarget.parentElement!.querySelectorAll<HTMLButtonElement>('[role="radio"]')];
    const next = radios[(radios.indexOf(event.currentTarget) + step + radios.length) % radios.length];
    next.focus();
    next.click();
  }
  const strengths: { value: BeatStrength; label: string }[] = [{ value: "off", label: "Off" }, { value: "subtle", label: "Subtle" }, { value: "strong", label: "Strong" }];
  const movements: { value: BackgroundMovement; label: string }[] = [{ value: "still", label: "Still" }, { value: "drift", label: "Slow drift" }, { value: "lively", label: "Lively" }];
  const placements: { value: GridPlacement; label: string }[] = [{ value: "bar", label: "In bar" }, { value: "across", label: "Across artwork" }, { value: "full", label: "Full width" }];
  const verticals: { value: GridVertical; label: string }[] = [{ value: "top", label: "Top" }, { value: "centre", label: "Centre" }, { value: "bottom", label: "Bottom" }];
</script>

{#snippet seg<T extends string>(label: string, options: { value: T; label: string }[], value: T, pick: (value: T) => void, hint?: string)}
  <div class="dm-row" role="radiogroup" aria-label={label}>
    <span class="dm-label">{label}</span>
    <span class="dm-seg">{#each options as option (option.value)}<button type="button" role="radio" aria-checked={value === option.value} class:on={value === option.value} onclick={() => pick(option.value)}>{option.label}</button>{/each}</span>
    {#if hint}<small>{hint}</small>{/if}
  </div>
{/snippet}

<ActionSheet label="Display" title="Display" closeLabel="Close display options" {anchorRect} groups={[]} {onClose} class="np-display-menu">
  {#snippet extra()}
    <div class="dm">
      <section aria-label="Presets">
        <h3>Presets</h3>
        <div class="dm-presets">
          {#each presets as preset (preset.id)}<button type="button" class="dm-chip" class:on={preset.id === activeId} aria-pressed={preset.id === activeId} onclick={() => onApplyPreset(preset.id)}>{preset.name}</button>{/each}
          {#if !activeId}<span class="dm-chip custom" aria-live="polite">Custom</span>{/if}
        </div>
        {#if naming}
          <form class="dm-name" onsubmit={(event) => { event.preventDefault(); commitName(); }}>
            <input type="text" aria-label={naming === "save" ? "Preset name" : "New preset name"} maxlength={MAX_PRESET_NAME} placeholder="Preset name" bind:value={nameText} />
            <button type="submit" disabled={!cleanPresetName(nameText)}>{naming === "save" ? "Save" : "Rename"}</button>
            <button type="button" onclick={() => { naming = null; }}>Cancel</button>
          </form>
        {:else}
          <div class="dm-actions">
            <button type="button" onclick={() => startNaming("save")}>Save current as preset…</button>
            {#if userActive}<button type="button" onclick={() => startNaming("rename")}>Rename</button><button type="button" class="danger" onclick={() => onDeletePreset(userActive.id)}>Delete</button>{/if}
          </div>
        {/if}
      </section>

      <section aria-label="Background">
        <h3>Background</h3>
        {@render seg("Background", [{ value: "ambient", label: "Ambient" }, { value: "black", label: "Black" }], config.background, (value) => onChange({ background: value }))}
        {@render seg("Tint player", [{ value: "fullscreen", label: "Full screen" }, { value: "everywhere", label: "Everywhere" }, { value: "off", label: "Off" }] as { value: CoverTintMode; label: string }[], coverTint, (value) => onCoverTint?.(value))}
        {#if config.background === "ambient"}{@render seg("Movement", movements, config.movement, (value) => onChange({ movement: value }))}{/if}
      </section>

      <section aria-label="Cover">
        <h3>Cover</h3>
        {@render seg("Cover", [{ value: "square", label: "Square" }, { value: "record", label: "Record" }], config.style, (value) => onChange({ style: value }))}
        {#if config.style === "record"}
          <div class="dm-row dm-spin" role="radiogroup" aria-label="Spin speed">
            <span class="dm-label">Spin speed{#if spinMultiplier !== 1} <button type="button" class="dm-link dm-mult" title="Back to ×1" aria-label={`Speed ${spinMultiplierLabel(spinMultiplier)}, reset to ×1`} onclick={() => onSpinMultiplier?.(1)}>{spinMultiplierLabel(spinMultiplier)}</button>{/if}</span>
            <span class="dm-seg">
              <button type="button" class="dm-step" aria-label="Slower" title="Slower" disabled={config.spinSpeed === "still" || spinMultiplier <= SPIN_MULTIPLIERS[0]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, -1))}>−</button>
              {#each [{ value: "still", label: "Still" }, { value: "record", label: "33⅓ rpm" }, { value: "bar", label: "One turn per bar" }, { value: "beat", label: "One turn per beat" }] as option (option.value)}<button type="button" role="radio" tabindex={config.spinSpeed === option.value ? 0 : -1} onkeydown={navigateSpin} aria-checked={config.spinSpeed === option.value} class:on={config.spinSpeed === option.value} onclick={() => onChange({ spinSpeed: option.value as NpDisplayConfig["spinSpeed"] })}>{option.label}</button>{/each}
              <button type="button" class="dm-step" aria-label="Faster" title="Faster" disabled={config.spinSpeed === "still" || spinMultiplier >= SPIN_MULTIPLIERS[SPIN_MULTIPLIERS.length - 1]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, 1))}>+</button>
            </span>
          </div>
        {/if}
        {#if config.style === "record"}{@render seg("Record label", [{ value: "none", label: "None" }, { value: "cover", label: "Cover" }], config.recordLabel, (value) => onChange({ recordLabel: value }))}{/if}
      </section>

      <section aria-label="Beat">
        <h3>Beat</h3>
        {@render seg("Beat grid", [{ value: "off", label: "Off" }, { value: "on", label: "On" }], config.grid ? "on" : "off", (value) => onChange({ grid: value === "on" }))}
        {#if config.grid}
          {@render seg("Grid placement", placements, config.gridPlacement, (value) => onChange({ gridPlacement: value }))}
          {#if config.gridPlacement === "full"}{@render seg("Grid position", verticals, config.gridVertical, (value) => onChange({ gridVertical: value }))}{/if}
        {/if}
        {@render seg("Pulse", strengths, config.pulse, (value) => onChange({ pulse: value }))}
        {@render seg("Ring", strengths, config.ring, (value) => onChange({ ring: value }))}
        {#if onLatency}
          <div class="dm-row">
            {#if outputDelay}<OutputDelayControl {...outputDelay} />{/if}
            <label class="dm-label" for="dm-visual-delay">{outputDelay ? "Fine adjustment" : "Visual delay"} <output>{latencyMs > 0 ? "+" : ""}{(latencyMs / 1000).toFixed(2)} s</output></label>
            <input id="dm-visual-delay" type="range" min="-2000" max="2000" step="10" value={latencyMs} aria-label="Visual delay" oninput={(event) => onLatency?.(Number(event.currentTarget.value))} />
            <small>Added on top of the output delay for lyrics, Pulse, Ring and the beat grid: later (+) or earlier (−).{#if latencyMs !== 0} <button type="button" class="dm-link" onclick={() => onLatency?.(0)}>Reset</button>{/if}</small>
          </div>
        {/if}
        {#if beatInfo && (config.pulse !== "off" || config.ring !== "off")}
          <p class="dm-beatinfo" role="status" data-kind={beatInfo.kind}>
            {#if beatInfo.kind === "grid"}{beatInfo.origin === "stream" ? "Analysed beat grid (from this stream)." : "Analysed beat grid."}
            {:else if beatInfo.kind === "live"}Following the live tempo{beatInfo.bpm ? ` (${Math.round(beatInfo.bpm)} BPM)` : ""}.
            {:else if beatInfo.kind === "tempo"}Live tempo {beatInfo.bpm ? `${Math.round(beatInfo.bpm)} BPM` : ""}: the beat position is approximate, so effects stay subtle.
            {:else if beatInfo.kind === "analyzing"}No beat info for this track yet. Analyzing…
            {:else}No beat info for this track yet, so Pulse and Ring have nothing to follow.{#if onEnableLiveBpm} <button type="button" class="dm-link" onclick={onEnableLiveBpm}>Turn on live tempo</button>{/if}{/if}
          </p>
        {/if}
      </section>

      <section aria-label="Layout">
        <h3>Layout</h3>
        {#if canSideBySide}
          <label class="dm-check"><input type="checkbox" checked={config.sideBySide} onchange={(event) => onChange({ sideBySide: event.currentTarget.checked })} /><span>Lyrics side by side</span></label>
        {/if}
        {#if onHideControls}<label class="dm-check"><input type="checkbox" checked={hideControls} onchange={(event) => onHideControls?.(event.currentTarget.checked)} /><span>Hide controls when idle</span></label>{/if}
        <label class="dm-check"><input type="checkbox" checked={config.slimKeep} onchange={(event) => onChange({ slimKeep: event.currentTarget.checked })} /><span>Keep a slim seek bar when controls hide</span></label>
      </section>

      <div class="dm-foot">
        {#if partyScreen}<button type="button" class="dm-link" onclick={() => { partyScreen.onOpen(); onClose(); }}>{partyScreen.label}</button>{/if}
        <button type="button" class="dm-link" onclick={() => { onMoreSettings(); onClose(); }}>More settings…</button>
      </div>
    </div>
  {/snippet}
</ActionSheet>

<style>
  .dm { display: grid; gap: 14px; padding: 6px 14px 12px; min-width: 0; max-width: 100%; box-sizing: border-box; }
  section { display: grid; gap: 8px; }
  h3 { margin: 0; font-size: 11px; letter-spacing: .12em; text-transform: uppercase; color: var(--muted); font-weight: 600; }
  .dm-row { display: grid; gap: 5px; }
  .dm-label { font-size: 13px; color: var(--text); }
  .dm-row small { color: var(--muted); font-size: 12px; }
  .dm-mult { margin-left: 4px; font-variant-numeric: tabular-nums; }
  .dm-step { min-width: 36px; padding: 0 !important; }
  .dm-seg { display: flex; flex-wrap: wrap; gap: 4px; }
  /* The phone sheet and the popover style every button as a full-width row: these are chips. */
  .dm :is(.dm-seg button, .dm-chip, .dm-actions button, .dm-name button, .dm-link) { width: auto !important; flex: 0 0 auto; justify-content: center; text-align: center; }
  .dm-seg button, .dm-chip, .dm-actions button, .dm-name button { min-height: 36px; padding: 0 12px; border-radius: 999px; border: 1px solid var(--line); background: transparent; color: var(--text); font: inherit; font-size: 13px; cursor: pointer; }
  .dm-seg button.on, .dm-chip.on { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .dm-chip.custom { border-style: dashed; color: var(--muted); cursor: default; display: inline-flex; align-items: center; }
  .dm-presets, .dm-actions { display: flex; flex-wrap: wrap; gap: 6px; }
  .dm-actions button { border-style: dashed; }
  .dm-actions .danger { color: var(--danger, #e5484d); }
  .dm-name { display: flex; gap: 6px; flex-wrap: wrap; }
  .dm-name input { flex: 1 1 140px; min-height: 36px; padding: 0 10px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font: inherit; }
  .dm-beatinfo { margin: 0; font-size: 12px; color: var(--muted); line-height: 1.4; }
  .dm-beatinfo .dm-link { padding: 0; min-height: 0; font-size: 12px; }
  .dm-row input[type=range] { width: 100%; }
  .dm-row output { color: var(--muted); font-variant-numeric: tabular-nums; margin-left: 6px; }
  .dm-row small .dm-link { padding: 0; min-height: 0; font-size: 12px; }
  .dm-check { display: flex; align-items: center; gap: 10px; min-height: 40px; font-size: 14px; }
  .dm-check input { width: 18px; height: 18px; }
  .dm-foot { display: flex; flex-wrap: wrap; gap: 6px 18px; padding-top: 4px; border-top: 1px solid var(--line); }
  .dm-link { background: transparent; border: 0; padding: 10px 0; min-height: 40px; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; text-underline-offset: .2em; }
  :global(.app-shell.light) .dm :is(.dm-seg button.on, .dm-chip.on) { color: #fff; }
  button:focus-visible, input:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
