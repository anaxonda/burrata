<script lang="ts">
  import { languages, languageName } from "./lib/languages";
  /** `first`: codes that are listed before the others. `extra`: a choice that is no language, with an empty code. */
  let { value = "", first = [], extra = "", closeable = true, onChange, onClose }: { value?: string; first?: string[]; extra?: string; closeable?: boolean; onChange: (language: string) => Promise<unknown> | void; onClose: () => void } = $props();
  let query = $state(""), busy = $state(false), error = $state("");
  const all = $derived([...(extra ? [{ code: "", name: extra }] : []), ...languages.filter(item => first.includes(item.code)).sort((a, b) => first.indexOf(a.code) - first.indexOf(b.code)), ...languages.filter(item => !first.includes(item.code))]);
  const results = $derived(all.filter(item => `${item.name} ${item.code}`.toLowerCase().includes(query.trim().toLowerCase())));
  const isChosen = (item: { code: string; name: string }) => value === item.code || Boolean(value) && languageName(value) === item.name;
  async function select(code: string) { busy = true; error = ""; try { await onChange(code); onClose(); } catch(failure) { error = String(failure); } finally { busy = false; } }
</script>
<div class="language-choices">
  <div class="language-search"><input type="search" aria-label="Search translation languages" placeholder="Search languages…" bind:value={query} />{#if closeable}<button type="button" class="language-close" aria-label="Close translation languages" title="Close" onclick={onClose}>×</button>{/if}</div>
  <div class="language-list" role="listbox" aria-label="Translation languages" aria-busy={busy}>
    {#each results as language (language.code)}<button type="button" role="option" aria-selected={isChosen(language)} disabled={busy} onclick={() => void select(language.code)}><span>{language.name}</span><small>{language.code}</small>{#if isChosen(language)}<span aria-hidden="true">✓</span>{/if}</button>{/each}
    {#if !results.length}<p>No languages found.</p>{/if}
  </div>
  {#if error}<p role="alert">{error}</p>{/if}
</div>
<style>
  button,input{box-sizing:border-box;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 7px);background:var(--raised,#ffffff08);color:var(--text,#e5ebe7);font:inherit;padding:8px 10px}button{cursor:pointer}button:focus-visible,input:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
  .language-choices{margin-top:8px;padding:8px;border:1px solid var(--line,#454a50);border-radius:var(--preset-corner, 9px)}.language-search{display:flex;align-items:center;gap:6px;margin-bottom:6px}.language-search input{flex:1;min-width:0}.language-close{flex:none;display:grid;place-items:center;width:34px;height:34px;padding:0;border:0;background:transparent;font-size:20px}.language-list{max-height:var(--language-list,210px);overflow:auto;display:grid;gap:2px}.language-list button{border:0;display:flex;align-items:center;gap:8px;text-align:left;background:transparent}.language-list button:hover,.language-list button[aria-selected="true"]{background:color-mix(in srgb,var(--accent) 12%,transparent)}.language-list small{margin-left:auto;color:var(--muted)}p{font-size:.85rem;color:var(--muted)}
  :global(.app-shell.phone .phone-actions) .language-search .language-close{width:44px;margin:0}:global(.app-shell.phone .phone-actions) .language-list button{margin:0}
</style>
