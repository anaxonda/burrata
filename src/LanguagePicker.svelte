<script lang="ts">
  import { dismissWhile } from "./lib/dismiss";
  import { languages, languageName } from "./lib/languages";
  let { value = "en", onChange }: { value?: string; onChange: (language: string) => Promise<unknown> | void } = $props();
  let root = $state<HTMLElement>(), trigger = $state<HTMLButtonElement>();
  let expanded = $state(false), query = $state(""), busy = $state(false), error = $state("");
  function close() {
    const inside = root?.contains(document.activeElement);
    expanded = false; query = "";
    if (inside) trigger?.focus({ preventScroll: true });
  }
  const results = $derived(languages.filter(item => `${item.name} ${item.code}`.toLowerCase().includes(query.trim().toLowerCase())));
  async function select(code: string) { busy = true; error = ""; try { await onChange(code); close(); } catch(failure) { error = String(failure); } finally { busy = false; } }
</script>
<div class="language-picker" bind:this={root} use:dismissWhile={{ open: expanded, onDismiss: close }}>
  <button bind:this={trigger} class="language-trigger" type="button" aria-label="Translation language" aria-expanded={expanded} onclick={() => expanded = !expanded}><span>Translation language</span><strong>{languageName(value)}</strong><span aria-hidden="true">⌄</span></button>
  {#if expanded}
    <div class="language-choices">
      <div class="language-search"><input type="search" aria-label="Search translation languages" placeholder="Search languages…" bind:value={query} /><button type="button" class="language-close" aria-label="Close translation languages" title="Close" onclick={close}>×</button></div>
      <div class="language-list" role="listbox" aria-label="Translation languages" aria-busy={busy}>
        {#each results as language (language.code)}<button type="button" role="option" aria-selected={value === language.code || languageName(value) === language.name} disabled={busy} onclick={() => void select(language.code)}><span>{language.name}</span><small>{language.code}</small>{#if languageName(value) === language.name}<span aria-hidden="true">✓</span>{/if}</button>{/each}
        {#if !results.length}<p>No languages found.</p>{/if}
      </div>
    </div>
  {/if}
  {#if error}<p role="alert">{error}</p>{/if}
</div>
<style>
  .language-picker{min-width:0}.language-trigger{display:flex;align-items:center;gap:10px;width:100%;text-align:left}.language-trigger strong{margin-left:auto;font-weight:500;color:var(--text)}
  button,input{box-sizing:border-box;border:1px solid var(--line,#454a50);border-radius:7px;background:var(--raised,#ffffff08);color:var(--text,#e5ebe7);font:inherit;padding:8px 10px}button{cursor:pointer}button:focus-visible,input:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
  .language-choices{margin-top:8px;padding:8px;border:1px solid var(--line,#454a50);border-radius:9px}.language-search{display:flex;align-items:center;gap:6px;margin-bottom:6px}.language-search input{flex:1;min-width:0}.language-close{flex:none;display:grid;place-items:center;width:34px;height:34px;padding:0;border:0;background:transparent;font-size:20px}.language-list{max-height:210px;overflow:auto;display:grid;gap:2px}.language-list button{border:0;display:flex;align-items:center;gap:8px;text-align:left;background:transparent}.language-list button:hover,.language-list button[aria-selected="true"]{background:color-mix(in srgb,var(--accent) 12%,transparent)}.language-list small{margin-left:auto;color:var(--muted)}p{font-size:.85rem;color:var(--muted)}
</style>
