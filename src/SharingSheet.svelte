<script lang="ts">
  import type { Snippet } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";

  let { title, onclose, children }: { title: string; onclose: () => void; children: Snippet } = $props();
</script>

<dialog aria-label={title} use:modalDialog={{ onCancel: onclose, noAutofocus: true }}>
  <header>
    <h3>{title}</h3>
    <button type="button" class="secondary" onclick={onclose}>Done</button>
  </header>
  <div class="sheet-content">{@render children()}</div>
</dialog>

<style>
  dialog { width: min(30rem, 96vw); max-height: 90dvh; padding: 0; background: var(--surface); color: var(--text); border: 1px solid var(--line); border-radius: 14px; }
  dialog::backdrop { background: rgb(0 0 0 / 55%); }
  header { position: sticky; top: 0; z-index: 1; display: flex; align-items: center; justify-content: space-between; gap: 0.6rem; padding: 0.8rem 1rem; background: var(--surface); border-bottom: 1px solid var(--line); }
  h3 { margin: 0; }
  .sheet-content { padding: 1rem; display: grid; gap: 0.8rem; overflow-wrap: anywhere; }
  @media (max-width: 600px) {
    dialog { margin: auto 0 0; width: 100%; max-width: 100%; border-radius: 14px 14px 0 0; padding-bottom: env(safe-area-inset-bottom); }
  }
</style>
