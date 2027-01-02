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

<!-- The name above, its choices below in one joined strip. A group's first row is named by the group heading, so it shows no second name. -->
{#snippet seg<T extends string>(label: string, options: { value: T; label: string }[], value: T, pick: (value: T) => void, headed = false)}
  <div class="dm-row" role="radiogroup" aria-label={label}>
    {#if !headed}<span class="dm-label">{label}</span>{/if}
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

      <section aria-label="Cover">
        <h3>Cover</h3>
        {@render seg("Cover", [{ value: "square", label: "Square" }, { value: "record", label: "Record" }], config.style, (value) => onChange({ style: value }), true)}
        {#if config.style === "record"}
          <div class="dm-row dm-spin">
            <span class="dm-head">
              <span class="dm-label">Spin speed{#if spinMultiplier !== 1} <button type="button" class="dm-link dm-mult" title="Back to ×1" aria-label={`Speed ${spinMultiplierLabel(spinMultiplier)}, reset to ×1`} onclick={() => onSpinMultiplier?.(1)}>{spinMultiplierLabel(spinMultiplier)}</button>{/if}</span>
              <span class="dm-seg dm-steps">
                <button type="button" class="dm-step" aria-label="Slower" title="Slower" disabled={config.spinSpeed === "still" || spinMultiplier <= SPIN_MULTIPLIERS[0]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, -1))}>−</button>
                <button type="button" class="dm-step" aria-label="Faster" title="Faster" disabled={config.spinSpeed === "still" || spinMultiplier >= SPIN_MULTIPLIERS[SPIN_MULTIPLIERS.length - 1]} onclick={() => onSpinMultiplier?.(stepSpinMultiplier(spinMultiplier, 1))}>+</button>
              </span>
            </span>
            <span class="dm-seg dm-spins" class:two={spinChoices.length === 2} role="radiogroup" aria-label="Spin speed">
              {#each spinChoices as option (option.value)}<button type="button" role="radio" tabindex={spinShown === option.value ? 0 : -1} onkeydown={navigateRadio} aria-checked={spinShown === option.value} aria-label={option.name} title={option.name} class:on={spinShown === option.value} onclick={() => onChange({ spinSpeed: option.value })}>{option.label}</button>{/each}
            </span>
          </div>
        {/if}
        {#if config.style === "record"}{@render seg("Record label", [{ value: "none", label: "None" }, { value: "cover", label: "Cover" }], config.recordLabel, (value) => onChange({ recordLabel: value }))}{/if}
      </section>

      <section aria-label="Background">
        <h3>Background</h3>
        {@render seg("Background", [{ value: "ambient", label: "Ambient" }, { value: "black", label: "Black" }], config.background, (value) => onChange({ background: value }), true)}
        {#if config.background === "ambient"}{@render seg("Movement", movements, config.movement, (value) => onChange({ movement: value }))}{/if}
        {@render seg("Tint player", [{ value: "fullscreen", label: "Full screen" }, { value: "everywhere", label: "Everywhere" }, { value: "off", label: "Off" }] as { value: CoverTintMode; label: string }[], coverTint, (value) => onCoverTint?.(value))}
      </section>

      {#if beats}
      <section aria-label="Beat effects">
        <h3>Beat effects</h3>
        {@render seg("Beat grid", [{ value: "off", label: "Off" }, { value: "on", label: "On" }], config.grid ? "on" : "off", (value) => onChange({ grid: value === "on" }))}
        {#if config.grid}
          {@render seg("Grid placement", placements, config.gridPlacement, (value) => onChange({ gridPlacement: value }))}
          {#if config.gridPlacement === "full"}{@render seg("Grid position", verticals, config.gridVertical, (value) => onChange({ gridVertical: value }))}{/if}
        {/if}
        {@render seg("Pulse", strengths, config.pulse, (value) => onChange({ pulse: value }))}
        {@render seg("Ring", strengths, config.ring, (value) => onChange({ ring: value }))}
        {#if beatOff}<p class="dm-note">Beat detection is off in Settings. Only songs with a saved beat grid have a beat.</p>{/if}
      </section>
      {/if}

      <section aria-label="Layout">
        <h3>Layout</h3>
        <div class="dm-checks">
        {#if canSideBySide}
          <label class="dm-check"><span>Lyrics side by side</span><input type="checkbox" class="setting-switch" role="switch" checked={config.sideBySide} onchange={(event) => onChange({ sideBySide: event.currentTarget.checked })} /></label>
        {/if}
        {#if onShowFullArtworkChange}<label class="dm-check"><span>Show full artwork</span><input type="checkbox" class="setting-switch" role="switch" checked={showFullArtwork} onchange={(event) => onShowFullArtworkChange?.(event.currentTarget.checked)} /></label>{/if}
        {#if onHideControls}<label class="dm-check"><span>Hide controls when idle</span><input type="checkbox" class="setting-switch" role="switch" checked={hideControls} onchange={(event) => onHideControls?.(event.currentTarget.checked)} /></label>{/if}
        <label class="dm-check"><span>Slim seek bar</span><input type="checkbox" class="setting-switch" role="switch" title="Keep a slim seek bar when controls hide" checked={config.slimKeep} onchange={(event) => onChange({ slimKeep: event.currentTarget.checked })} /></label>
        </div>
      </section>
    </div>
  {/snippet}
</ActionSheet>

<style>
  .dm { container-type: inline-size; display: grid; gap: 0; padding: 2px 14px 10px; min-width: 0; max-width: 100%; box-sizing: border-box; }
  .dm-note { margin: 0; color: var(--muted); font-size: 12px; line-height: 1.4; }
  section { display: grid; grid-template-columns: minmax(0, 1fr); gap: 7px; padding: 9px 0; border-top: 1px solid var(--line); }
  section:first-child { border-top: 0; padding-top: 4px; }
  h3 { margin: 0; font-size: 11px; letter-spacing: .12em; text-transform: uppercase; color: var(--muted); font-weight: 600; }
  /* The name above, the choices below; a wide menu puts the name beside them, on one line. */
  .dm-row { display: grid; grid-template-columns: minmax(0, 1fr); align-items: center; gap: 3px 10px; min-width: 0; }
  .dm-label { font-size: 13px; color: var(--text); white-space: nowrap; }
  .dm-mult { margin-left: 4px; font-variant-numeric: tabular-nums; }
  .dm-spin { grid-template-columns: minmax(0, 1fr) auto; }
  .dm-head { display: contents; }
  .dm-head .dm-label { grid-column: 1; grid-row: 1; }
  .dm-head .dm-steps { grid-column: 2; grid-row: 1; width: 88px; }
  .dm-spin .dm-spins { grid-column: 1 / -1; }
  /* The phone sheet and the popover style every button as a full-width row: these are not rows. */
  .dm :is(.dm-seg button, .dm-chip, .dm-actions button, .dm-name button, .dm-link) { width: auto !important; margin: 0 !important; justify-content: center; text-align: center; min-height: var(--dm-target, 32px) !important; }
  /* One joined strip: equal height, one outline, hairlines between the choices. */
  .dm-seg { display: flex; flex-wrap: nowrap; min-width: 0; border: 1px solid var(--line); border-radius: var(--preset-corner, 10px); overflow: hidden; }
  .dm-seg button { flex: 1 1 auto; min-width: 0; padding: 2px 8px; border: 0; border-radius: 0; box-shadow: -1px 0 0 var(--line), 0 -1px 0 var(--line); background: transparent; color: var(--text); font: inherit; font-size: 13px; line-height: 1.2; cursor: pointer; }
  .dm-seg button:disabled { opacity: .45; cursor: default; }
  .dm-seg button:focus-visible { outline-offset: -3px; }
  .dm-seg button.on:focus-visible { outline-color: var(--accent-ink); }
  /* Spin speed: two tidy rows (the two fixed speeds, then the three that follow the beat); one row where it fits. */
  .dm-spins { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); }
  .dm-spins button { grid-column: span 2; padding-inline: 2px; }
  .dm-spins button:nth-child(-n + 2), .dm-spins.two button { grid-column: span 3; }
  .dm-chip, .dm-actions button, .dm-name button { flex: 0 0 auto; padding: 0 10px; border-radius: var(--preset-corner, 999px); border: 1px solid var(--line); background: transparent; color: var(--text); font: inherit; font-size: 13px; cursor: pointer; }
  .dm-seg button.on, .dm-chip.on { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); font-weight: 600; }
  .dm-chip.custom { border-style: dashed; color: var(--muted); cursor: default; display: inline-flex; align-items: center; min-height: var(--dm-target, 32px); }
  .dm-presets { display: flex; flex-wrap: wrap; gap: 6px; }
  .dm-actions { display: contents; }
  .dm-actions button { border-style: dashed; }
  .dm-actions .danger { color: var(--danger, #e5484d); }
  .dm-name { display: flex; gap: 6px; flex-wrap: wrap; }
  .dm-name input { flex: 1 1 140px; min-height: var(--dm-target, 30px); padding: 0 10px; border-radius: var(--preset-corner, 8px); border: 1px solid var(--line); background: var(--surface); color: var(--text); font: inherit; }
  /* The global label rule stacks its children and adds a margin; a toggle row is left-aligned and compact. */
  .dm .dm-check { display: flex; flex-direction: row; align-items: center; justify-content: space-between; text-align: left; gap: 10px; min-height: var(--dm-target, 30px); margin: 0; font-size: 13px; color: var(--text); cursor: pointer; }
  .dm-check input.setting-switch { flex: none; margin: 0; }
  /* The app's own toggle (setting-switch), two per row when the menu is wide enough so the menu stays compact. */
  .dm-checks { display: grid; grid-template-columns: minmax(0, 1fr); gap: 0 22px; }
  @container (min-width: 380px) { .dm-checks { grid-template-columns: repeat(2, minmax(0, 1fr)); } }
  @container (min-width: 440px) {
    .dm-row:not(.dm-spin):has(> .dm-label) { grid-template-columns: 96px minmax(0, 1fr); }
    .dm-spins { grid-template-columns: none; grid-auto-flow: column; grid-auto-columns: auto; }
    .dm-spins button, .dm-spins button:nth-child(-n + 2), .dm-spins.two button { grid-column: auto; }
  }
  .dm-link { background: transparent; border: 0; padding: 0; color: var(--accent); font: inherit; cursor: pointer; text-decoration: underline; text-underline-offset: .2em; }
  .dm .dm-mult { min-height: 24px !important; }
  :global(.app-shell.light) .dm :is(.dm-seg button.on, .dm-chip.on) { color: #fff; }
  /* Touch targets on phones, and a smaller sheet title so more of the menu fits. */
  :global(.app-shell.phone) .dm { --dm-target: 40px; padding-inline: 0; }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm)) { padding-top: 6px; padding-inline: 16px; }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm) .phone-sheet-title) { min-height: 0; margin: 0; padding: 0; }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm) .phone-sheet-title h2) { margin: 0; font-size: 16px; }
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm) .phone-sheet-title button) { min-height: 40px; height: 40px; }
  /* Desktop popover: the title row stays put and only the choices scroll under it. */
  :global(.action-menu.np-display-menu[open]) { display: flex; flex-direction: column; overflow: hidden; padding-bottom: 0; }
  :global(.action-menu.np-display-menu > header) { flex: none; margin-bottom: 0; }
  :global(.action-menu.np-display-menu) .dm { min-height: 0; overflow-y: auto; overscroll-behavior: contain; align-content: start; }
  /* Phone sheet: the list scrolls to the sheet's edge; the safe area comes after the last row, not under the scroller. */
  :global(.app-shell.phone .phone-actions.phone-sheet:has(.dm)) { padding-bottom: 0; }
  :global(.app-shell.phone) .dm { padding-bottom: max(12px, var(--sai-bottom)); }
  /* Short landscape screens: tighter groups so more fits before the sheet has to scroll. */
  @media (max-height: 480px) { section { padding: 5px 0; gap: 4px; } }
  button:focus-visible, input:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .dm-seg button:focus-visible { outline-offset: -3px; }
</style>
