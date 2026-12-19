<script lang="ts">
  import { artistSourceLabel, effectiveOrder } from "./lib/artist-sources";
  let { label, order, defaults, onchange }: {
    label: string; order: readonly string[] | undefined; defaults: readonly string[]; onchange: (order: string[]) => void;
  } = $props();
  const ids = $derived(effectiveOrder(order, defaults));
  function move(index: number, delta: number) {
    const next = [...ids];
    const target = index + delta;
    if (target < 0 || target >= next.length) return;
    [next[index], next[target]] = [next[target]!, next[index]!];
    onchange(next);
  }
</script>
<ol class="artist-source-order" aria-label={label}>
  {#each ids as id, index (id)}
    <li><span>{index + 1}. {artistSourceLabel(id)}</span>
      <button type="button" aria-label={`Move ${artistSourceLabel(id)} up`} disabled={index === 0} onclick={() => move(index, -1)}>↑</button>
      <button type="button" aria-label={`Move ${artistSourceLabel(id)} down`} disabled={index === ids.length - 1} onclick={() => move(index, 1)}>↓</button>
    </li>
  {/each}
</ol>
<style>
  ol{list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:.25rem}li{display:flex;gap:.4rem;align-items:center}li span{min-width:15rem}button{background:var(--raised);color:var(--text);border:1px solid var(--line);border-radius:6px;padding:.1rem .5rem;cursor:pointer}button:disabled{opacity:.4;cursor:default}
  @media (max-width: PHONE_MAX_WIDTH){ li span{min-width:0;flex:1 1 0;overflow-wrap:anywhere} li button{min-width:44px;min-height:44px} ol{max-width:100%} }
</style>
