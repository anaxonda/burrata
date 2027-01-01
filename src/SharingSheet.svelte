<script lang="ts">
  import type { Snippet } from "svelte";
  import { confirmDialog } from "./lib/confirm.svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { dragToDismiss } from "./lib/touch-gestures";

  let { title, titleId, onclose, dirty = false, children, footer }: {
    title: string; titleId?: string; footer?: Snippet; onclose: () => void; /** Unsaved edits: ask before the sheet closes. */ dirty?: boolean; children: Snippet;
  } = $props();
  let asking = false;
  /** Escape, Back, a tap outside and a pull down. The buttons close at once. "kept": the sheet stays open. */
  async function close(): Promise<"kept" | void> {
    if (asking) return "kept";
    if (dirty) {
      asking = true;
      const discard = await confirmDialog("Your changes are not saved.", { title: "Discard changes?", confirmLabel: "Discard", cancelLabel: "Keep editing", danger: true });
      asking = false;
      if (!discard) return "kept";
    }
    onclose();
  }
  const pull = $derived({ onDismiss: () => void close(), sheetSelector: "dialog", slideOut: !dirty, enabled: () => window.matchMedia?.("(max-width: 600px)").matches ?? false });
</script>

<dialog aria-label={title} aria-labelledby={titleId} use:modalDialog={{ onCancel: close, outside: true, noAutofocus: true }}>
  <header use:dragToDismiss={pull}>
    <h3 id={titleId}>{title}</h3>
    <button type="button" aria-label="Close" class="icon-button" onclick={onclose}>✕</button>
  </header>
  <div class="sheet-content">{@render children()}</div>
  {#if footer}<footer>{@render footer()}</footer>{/if}
</dialog>

<style>
  dialog { width: min(30rem, 96vw); max-height: 90dvh; padding: 0; background: var(--surface); color: var(--text); border: 1px solid var(--line); border-radius: var(--preset-corner, 14px); }
  dialog::backdrop { background: rgb(0 0 0 / 55%); }
  header { position: sticky; top: 0; z-index: 1; display: flex; align-items: center; justify-content: space-between; gap: 0.6rem; padding: 0.8rem 1rem; background: var(--surface); border-bottom: 1px solid var(--line); }
  footer { position: sticky; bottom: 0; display: flex; align-items: center; justify-content: flex-end; gap: 0.5rem; flex-wrap: wrap; padding: 0.75rem 1rem; background: var(--surface); border-top: 1px solid var(--line); }
  footer :global(small) { margin-right: auto; color: var(--muted); }
  .sheet-content :global(.permission-group) { margin: 0; border: 0; border-top: 1px solid var(--line); padding: 0; min-width: 0; }
  .sheet-content :global(.permission-group > summary) { cursor: pointer; display: flex; list-style: none; align-items: center; gap: 0.6rem; padding: 0.75rem 0; font-weight: 600; font-size: 0.9rem; }
  .sheet-content :global(.permission-group > summary::-webkit-details-marker) { display: none; }
  .sheet-content :global(.permission-group > summary::after) { content: "›"; margin-left: auto; font-size: 1.2rem; color: var(--muted); }
  .sheet-content :global(.permission-group[open] > summary::after) { transform: rotate(90deg); }
  .sheet-content :global(.permission-group[open] > summary) { color: var(--accent); }
  .sheet-content :global(.permission-group > summary small) { display: block; font-size: 0.8rem; margin-top: 0.2rem; font-weight: 400; color: var(--muted); }
  .sheet-content :global(.permission-group > label) { display: flex; flex-direction: row; text-align: left; align-items: center; justify-content: space-between; gap: 0.6rem; padding: 0.6rem 0.7rem; min-height: 44px; margin: 0; font-size: 0.85rem; background: var(--raised); border-radius: var(--preset-corner, 8px); margin-bottom: 0.35rem; }
  .sheet-content :global(.permission-group > label select), .sheet-content :global(.permission-group > label input[type="text"]) { min-width: 0; max-width: 58%; }
  .sheet-content :global(.permission-group input[type="checkbox"]) { flex: none; width: auto; accent-color: var(--accent); }
  h3 { margin: 0; min-width: 0; font-size: 18px; line-height: 1.25; }
  .sheet-content { padding: 1rem; display: grid; gap: 0.8rem; overflow-wrap: anywhere; }
  @media (max-width: 600px) {
    /* Same rhythm as the other phone sheets: 18px title, 48px rows, full-width 44px footer buttons. */
    header { touch-action: none; }
    header .icon-button { width: 44px; min-height: 44px; }
    .sheet-content :global(.permission-group > summary) { min-height: 48px; padding-block: 0.35rem; font-size: 15px; }
    footer :global(button) { flex: 1 1 0; min-height: 44px; }
    footer :global(small) { flex: 1 1 100%; }
    dialog { margin: auto 0 0; width: 100%; max-width: 100%; border-radius: var(--preset-corner, 14px) var(--preset-corner, 14px) 0 0; padding-bottom: var(--sai-bottom); transform: translateY(var(--sheet-y)); /* unset = none */ }
    :global(.app-shell.phone) dialog { max-width: 100%; }
  }
</style>
