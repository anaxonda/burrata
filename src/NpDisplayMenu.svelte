<script lang="ts">
    /**
   * Now Playing "Display" menu: display-related items only (presets, background, cover, beat grid and effects, layout toggles: lyrics side by side, full artwork, hide controls when idle, slim seek bar). Timing, controls and settings live in the ⋯ menu (NpTimingMenu). Changes apply live (the parent owns the
   * state). Popover on desktop, bottom sheet on phones (ActionSheet). Fine-tuning (spin speed, latency, grid zoom) stays in Settings.
   */
  import ActionSheet from "./ActionSheet.svelte";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import { cleanPresetName, MAX_PRESET_NAME, type NpDisplayConfig, type NpPreset } from "./lib/np-display";
  import type { CoverTintMode } from "./lib/cover-tint";
  import { stepSpinMultiplier, spinMultiplierLabel, SPIN_MULTIPLIERS } from "./lib/np-appearance";
  import type { BackgroundMovement, BeatStrength, GridPlacement, GridVertical } from "./lib/np-appearance";

  let { config, presets, activeId = null, canSideBySide = true, beatOff = false, beats = true, anchorRect = null, showFullArtwork = false, onShowFullArtworkChange, spinMultiplier = 1, onSpinMultiplier, coverTint = "fullscreen", onCoverTint, hideControls = true, onHideControls, onChange, onApplyPreset, onSavePreset, onRenamePreset, onDeletePreset, onClose }: {
    config: NpDisplayConfig; presets: NpPreset[]; activeId?: string | null; canSideBySide?: boolean; anchorRect?: MenuAnchorRect | null;
    /** "Beat detection" is off in Settings: say why the effects may stay still. */ beatOff?: boolean;
    /** False for a guest the host gives no beats: only the choices that need no analysis. */ beats?: boolean;
    /** Show the whole cover instead of filling the view. */ showFullArtwork?: boolean; onShowFullArtworkChange?: (show: boolean) => void;
    /** Tint the player chrome with the cover colours (a device setting, not part of presets). */ coverTint?: CoverTintMode; onCoverTint?: (value: CoverTintMode) => void;
    /** Auto-hide of the playback controls in the artwork view (a separate stored setting). */ hideControls?: boolean; onHideControls?: (value: boolean) => void;
    /** Manual record speed: multiplier on the selected spin mode. */ spinMultiplier?: number; onSpinMultiplier?: (value: number) => void;
    onChange: (patch: Partial<NpDisplayConfig>) => void;
    onApplyPreset: (id: string) => void; onSavePreset: (name: string) => void; onRenamePreset: (id: string, name: string) => void; onDeletePreset: (id: string) => void;
    onClose: () => void;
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
  function navigateRadio(event: KeyboardEvent & { currentTarget: HTMLButtonElement }) {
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
  const spins: { value: NpDisplayConfig["spinSpeed"]; label: string; name: string }[] = [
    { value: "still", label: "Still", name: "Still" }, { value: "record", label: "33⅓ rpm", name: "33⅓ rpm" },
    { value: "bars2", label: "Every 2 bars", name: "One turn every two bars" }, { value: "bar", label: "Every bar", name: "One turn per bar" }, { value: "beat", label: "Every beat", name: "One turn per beat" },
  ];
  /** Without beats a record turns at its own speed, whatever was saved. */
  const spinChoices = $derived(beats ? spins : spins.filter(option => option.value === "still" || option.value === "record"));
  const spinShown = $derived(beats || config.spinSpeed === "still" ? config.spinSpeed : "record");
  const movements: { value: BackgroundMovement; label: string }[] = [{ value: "still", label: "Still" }, { value: "drift", label: "Slow drift" }, { value: "lively", label: "Lively" }];
  const placements: { value: GridPlacement; label: string }[] = [{ value: "bar", label: "In bar" }, { value: "across", label: "Across artwork" }, { value: "full", label: "Full width" }];
  const verticals: { value: GridVertical; label: string }[] = [{ value: "top", label: "Top" }, { value: "centre", label: "Centre" }, { value: "bottom", label: "Bottom" }];
</script>

{#snippet seg<T extends string>(label: string, options: { value: T; label: string }[], value: T, pick: (value: T) => void, wide = false)}
  <div class="dm-row" class:wide role="radiogroup" aria-label={label}>
    <span class="dm-label">{label}</span>
    <span class="dm-seg">{#each options as option (option.value)}<button type="button" role="radio" tabindex={value === option.value ? 0 : -1} onkeydown={navigateRadio} aria-checked={value === option.value} class:on={value === option.value} onclick={() => pick(option.value)}>{option.label}</button>{/each}</span>
  </div>
{/snippet}

<ActionSheet label="Display" title="Display" closeLabel="Close display options" {anchorRect} groups={[]} {onClose} class="np-display-menu">
  {#snippet extra()}
    <div class="dm">
      {#if beats}
      <section aria-label="Presets">
        <h3>Presets</h3>
        {#if naming}
          <form class="dm-name" onsubmit={(event) => { event.preventDefault(); commitName(); }}>
            <input type="text" aria-label={naming === "save" ? "Preset name" : "New preset name"} maxlength={MAX_PRESET_NAME} placeholder="Preset name" bind:value={nameText} />
            <button type="submit" disabled={!cleanPresetName(nameText)}>{naming === "save" ? "Save" : "Rename"}</button>
            <button type="button" onclick={() => { naming = null; }}>Cancel</button>
          </form>
        {:else}
          <div class="dm-presets">
            {#each presets as preset (preset.id)}<button type="button" class="dm-chip" class:on={preset.id === activeId} aria-pressed={preset.id === activeId} onclick={() => onApplyPreset(preset.id)}>{preset.name}</button>{/each}
            {#if !activeId}<span class="dm-chip custom" aria-live="polite">Custom</span>{/if}
            <span class="dm-actions">
              <button type="button" onclick={() => startNaming("save")}>Save current as preset…</button>
              {#if userActive}<button type="button" onclick={() => startNaming("rename")}>Rename</button><button type="button" class="danger" onclick={() => onDeletePreset(userActive.id)}>Delete</button>{/if}
            </span>
          </div>
        {/if}
      </section>
      {/if}

      <section aria-label="Background">
        {@render seg("Background", [{ value: "ambient", label: "Ambient" }, { value: "black", label: "Black" }], config.background, (value) => onChange({ background: value }))}
        {@render seg("Tint player", [{ value: "fullscreen", label: "Full screen" }, { value: "everywhere", label: "Everywhere" }, { value: "off", label: "Off" }] as { value: CoverTintMode; label: string }[], coverTint, (value) => onCoverTint?.(value), true)}
        {#if config.background === "ambient"}{@render seg("Movement", movements, config.movement, (value) => onChange({ movement: value }), true)}{/if}
      </section>

      <section aria-label="Cover">
        {@render seg("Cover", [{ value: "square", label: "Square" }, { value: "record", label: "Record" }], config.style, (value) => onChange({ style: value }))}
        {#if config.style === "record"}
          <div class="dm-row stack dm-spin">
            <span class="dm-head">
              <span class="dm-label">Spin speed{#if spinMultiplier !== 1} <button type="button" class="dm-link dm-mult" title="Back to ×1" aria-label={`Speed ${spinMultiplierLabel(spinMultiplier)}, reset to ×1`} onclick={() => onSpinMultiplier?.(1)}>{spinMultiplierLabel(spinMultiplier)}</button>{/if}</span>
              <span class="dm-seg dm-steps">
                <button type="button" class="dm-step" aria-label="Slower" title="Slower" disabled={config.spinSpeed === "still" || spinMultiplier <= SPIN_MULTIPLIERS[0]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, -1))}>−</button>
                <button type="button" class="dm-step" aria-label="Faster" title="Faster" disabled={config.spinSpeed === "still" || spinMultiplier >= SPIN_MULTIPLIERS[SPIN_MULTIPLIERS.length - 1]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, 1))}>+</button>
              </span>
            </span>
            <span class="dm-seg" role="radiogroup" aria-label="Spin speed">
              {#each spinChoices as option (option.value)}<button type="button" role="radio" tabindex={spinShown === option.value ? 0 : -1} onkeydown={navigateRadio} aria-checked={spinShown === option.value} aria-label={option.name} title={option.name} class:on={spinShown === option.value} onclick={() => onChange({ spinSpeed: option.value })}>{option.label}</button>{/each}
            </span>
          </div>
        {/if}
        {#if config.style === "record"}{@render seg("Record label", [{ value: "none", label: "None" }, { value: "cover", label: "Cover" }], config.recordLabel, (value) => onChange({ recordLabel: value }))}{/if}
      </section>

      {#if beats}
      <section aria-label="Beat">
        {@render seg("Beat grid", [{ value: "off", label: "Off" }, { value: "on", label: "On" }], config.grid ? "on" : "off", (value) => onChange({ grid: value === "on" }))}
        {#if config.grid}
          {@render seg("Grid placement", placements, config.gridPlacement, (value) => onChange({ gridPlacement: value }), true)}
          {#if config.gridPlacement === "full"}{@render seg("Grid position", verticals, config.gridVertical, (value) => onChange({ gridVertical: value }))}{/if}
        {/if}
        {@render seg("Pulse", strengths, config.pulse, (value) => onChange({ pulse: value }))}
        {@render seg("Ring", strengths, config.ring, (value) => onChange({ ring: value }))}
        {#if beatOff}<p class="dm-note">Beat detection is off in Settings. Only songs with a saved beat grid have a beat.</p>{/if}
      </section>
      {/if}

      <section aria-label="Layout" class="dm-checks">
        {#if canSideBySide}
          <label class="dm-check"><span>Lyrics side by side</span><input type="checkbox" class="setting-switch" role="switch" checked={config.sideBySide} onchange={(event) => onChange({ sideBySide: event.currentTarget.checked })} /></label>
        {/if}
        {#if onShowFullArtworkChange}<label class="dm-check"><span>Show full artwork</span><input type="checkbox" class="setting-switch" role="switch" checked={showFullArtwork} onchange={(event) => onShowFullArtworkChange?.(event.currentTarget.checked)} /></label>{/if}
        {#if onHideControls}<label class="dm-check"><span>Hide controls when idle</span><input type="checkbox" class="setting-switch" role="switch" checked={hideControls} onchange={(event) => onHideControls?.(event.currentTarget.checked)} /></label>{/if}
        <label class="dm-check"><span>Slim seek bar</span><input type="checkbox" class="setting-switch" role="switch" title="Keep a slim seek bar when controls hide" checked={config.slimKeep} onchange={(event) => onChange({ slimKeep: event.currentTarget.checked })} /></label>
      </section>
    </div>
  {/snippet}
</ActionSheet>

<style>
  .dm { container-type: inline-size; display: grid; gap: 0; padding: 2px 14px 10px; min-width: 0; max-width: 100%; box-sizing: border-box; }
  .dm-note { margin: 0; color: var(--muted); font-size: 12px; line-height: 1.4; }
  section { display: grid; gap: 6px; padding: 9px 0; border-top: 1px solid var(--line); }
  section:first-child { border-top: 0; padding-top: 4px; }
  h3 { margin: 0; font-size: 11px; letter-spacing: .12em; text-transform: uppercase; color: var(--muted); font-weight: 600; }
  /* One label per row, inline with its segmented control; wide controls (.stack) put the label above. */
  .dm-row { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 10px; min-height: 30px; }
  .dm-row.stack { display: grid; gap: 4px; align-items: start; }
  /* Three-option controls with long labels stack under their label only in a narrow popover. */
  @container (max-width: 320px) { .dm-row.wide { display: grid; gap: 4px; align-items: start; } .dm-row.wide .dm-label { flex: none; } }
  .dm-label { font-size: 13px; color: var(--text); flex: 0 0 84px; }
  .dm-row.stack .dm-label { flex: none; }
  .dm-mult { margin-left: 4px; font-variant-numeric: tabular-nums; }
  .dm-step { min-width: 32px; padding: 0 !important; }
  .dm-head { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .dm-head .dm-steps { flex: none; }
  .dm-seg { display: flex; flex-wrap: wrap; gap: 4px; flex: 1 1 0; min-width: 0; }
  /* The phone sheet and the popover style every button as a full-width row: these are chips. */
  .dm :is(.dm-seg button, .dm-chip, .dm-actions button, .dm-name button, .dm-link) { width: auto !important; flex: 0 0 auto; justify-content: center; text-align: center; margin: 0 !important; min-height: 32px !important; }
  .dm-seg button, .dm-chip, .dm-actions button, .dm-name button { min-height: 32px; padding: 0 10px; border-radius: 999px; border: 1px solid var(--line); background: transparent; color: var(--text); font: inherit; font-size: 13px; cursor: pointer; }
  .dm-seg button.on, .dm-chip.on { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .dm-chip.custom { border-style: dashed; color: var(--muted); cursor: default; display: inline-flex; align-items: center; }
  .dm-presets { display: flex; flex-wrap: wrap; gap: 6px; }
  .dm-actions { display: contents; }
  .dm-actions button { border-style: dashed; }
  .dm-actions .danger { color: var(--danger, #e5484d); }
  .dm-name { display: flex; gap: 6px; flex-wrap: wrap; }
  .dm-name input { flex: 1 1 140px; min-height: 30px; padding: 0 10px; border-radius: 8px; border: 1px solid var(--line); background: var(--surface); color: var(--text); font: inherit; }
  /* The global label rule stacks its children and adds a margin; a toggle row is left-aligned and compact. */
  .dm .dm-check { display: flex; flex-direction: row; align-items: center; justify-content: space-between; text-align: left; gap: 10px; min-height: 30px; margin: 0; font-size: 13px; color: var(--text); cursor: pointer; }
  .dm-check input.setting-switch { flex: none; margin: 0; }
  /* The app's own toggle (setting-switch), two per row when the menu is wide enough so the menu stays compact. */
  .dm-checks { grid-template-columns: minmax(0, 1fr); gap: 0 22px; }
  @container (min-width: 380px) { .dm-checks { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  .dm-link { background: transparent; border: 0; padding: 0; min-height: 24px; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; text-underline-offset: .2em; }
  :global(.app-shell.light) .dm :is(.dm-seg button.on, .dm-chip.on) { color: #fff; }
  /* Short landscape screens: tighter rows so more fits before the sheet has to scroll. */
  @media (max-height: 480px) { section { padding: 5px 0; gap: 3px; } .dm-row { min-height: 28px; } .dm-seg button, .dm-chip, .dm-actions button, .dm-name button { min-height: 28px; } .dm :is(.dm-seg button, .dm-chip, .dm-actions button, .dm-name button, .dm-link) { min-height: 28px !important; } }
  button:focus-visible, input:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
</style>
