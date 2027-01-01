<script lang="ts">
  // A choice setting as a button showing the current value; it opens the shared menu (popover on desktop, bottom sheet
  // on phone) instead of a native <select>. Use inside SettingRow.
  import { tick } from "svelte";
  import ActionSheet from "./ActionSheet.svelte";
  import type { ActionGroup } from "./lib/track-actions";

  let { id = undefined, label, value, options, disabled = false, wrapValue = false, onchange }: {
    id?: string;
    /** Accessible name of the setting ("Theme"); the button reads "Theme: Dark". */
    label: string;
    value: string | number;
    options: readonly { value: string | number; label: string; hint?: string }[];
    disabled?: boolean;
    wrapValue?: boolean;
    onchange: (value: string) => void;
  } = $props();
  let open = $state(false);
  let button = $state<HTMLButtonElement>();
  let anchorRect = $state<{ left: number; top: number; right: number; bottom: number } | null>(null);
  const current = $derived(options.find(option => String(option.value) === String(value))?.label ?? String(value));
  const groups = $derived<ActionGroup[]>([{ id: "play", title: label, entries: options.map(option => ({
    id: String(option.value), label: option.label, icon: String(option.value) === String(value) ? "select" : "none", destructive: false, primary: false, disabled: false,
    pressed: String(option.value) === String(value), detail: String(option.value) === String(value) ? (option.hint ? `Current · ${option.hint}` : "Current") : option.hint,
    run: () => onchange(String(option.value)),
  })) }]);
  function show() {
    const box = button?.getBoundingClientRect();
    anchorRect = box ? { left: box.left, top: box.top, right: box.right, bottom: box.bottom } : null;
    open = true;
  }

  async function close() {
    open = false;
    // The trigger stays inert until the dialog is removed from the top layer.
    await tick();
    if (!open && button?.isConnected && button.ownerDocument.activeElement === button.ownerDocument.body) {
      button.focus({ preventScroll: true });
    }
  }
</script>
<button type="button" class="setting-choice" class:wrap-value={wrapValue} {id} bind:this={button} aria-haspopup="dialog" aria-expanded={open} {disabled} aria-label={`${label}: ${current}`} onclick={show}>
  <span>{current}</span><span class="setting-choice-caret" aria-hidden="true">▾</span>
</button>
{#if open}
  <ActionSheet class="setting-choice-menu" {label} title={label} closeLabel={`Close ${label}`} {anchorRect} anchorAlign="end" {groups} onClose={close} />
{/if}
<style>
  .setting-choice { display: inline-flex; align-items: center; justify-content: space-between; gap: 8px; min-width: 7.5rem; max-width: 100%; }
  .setting-choice > span:first-child { overflow: hidden; text-overflow: ellipsis; }
  .setting-choice-caret { color: var(--muted); font-size: 11px; }
  .setting-choice.wrap-value { min-width: min(7.5rem, 100%); }
  .setting-choice.wrap-value > span:first-child { min-width: 0; overflow: visible; white-space: normal; overflow-wrap: anywhere; text-align: start; }
  .setting-choice.wrap-value > .setting-choice-caret { flex: none; }
</style>
