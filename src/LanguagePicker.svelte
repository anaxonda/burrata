<script lang="ts">
  import { dismissWhile } from "./lib/dismiss";
  import { languageName } from "./lib/languages";
  import LanguageList from "./LanguageList.svelte";
  /** `extra`: a choice that is no language; its value is empty. */
  let { value = "en", label = "Translation language", first, extra = "", onChange }: { value?: string; label?: string; first?: string[]; extra?: string; onChange: (language: string) => Promise<unknown> | void } = $props();
  let root = $state<HTMLElement>(), trigger = $state<HTMLButtonElement>();
  let expanded = $state(false);
  function close() {
    const inside = root?.contains(document.activeElement);
    expanded = false;
    if (inside) trigger?.focus({ preventScroll: true });
  }
</script>
<div class="language-picker" bind:this={root} use:dismissWhile={{ open: expanded, onDismiss: close }}>
  <button bind:this={trigger} class="language-trigger" type="button" aria-label={label} aria-expanded={expanded} onclick={() => expanded = !expanded}><span>{label}</span><strong>{value ? languageName(value) : extra || "Choose…"}</strong><span aria-hidden="true">⌄</span></button>
  {#if expanded}<LanguageList {value} {first} {extra} {onChange} onClose={close} />{/if}
</div>
<style>
  .language-picker{min-width:0}.language-trigger{display:flex;align-items:center;gap:10px;width:100%;text-align:left;white-space:normal}.language-picker + :global(.language-picker){margin-top:8px}.language-trigger strong{margin-left:auto;text-align:right;min-width:0;font-weight:500;color:var(--text)}
  button{box-sizing:border-box;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 7px);background:var(--raised,#ffffff08);color:var(--text,#e5ebe7);font:inherit;padding:8px 10px;cursor:pointer}button:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
</style>
