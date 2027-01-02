<script lang="ts">
  // Ordered source list ("Play from" / "Download from"). The stored settings
  // model is unchanged: the first enabled source is the preferred source, the
  // remaining enabled sources are the fallback order, and the fallback switch
  // is on whenever more than one source is enabled.
  type Source = { id: string; name: string; canLead?: boolean; note?: string };
  let { id = undefined, label, primary, fallbackEnabled, fallback, sources, onchange }: {
    id?: string;
    label: string;
    primary: string;
    fallbackEnabled: boolean;
    fallback: string[];
    sources: Source[];
    onchange: (primary: string, fallbackEnabled: boolean, fallback: string[]) => void;
  } = $props();

  const known = (value: string) => sources.find(source => source.id === value);
  const canLead = (value: string | undefined) => value !== undefined && known(value)?.canLead !== false;
  const enabledIds = $derived.by(() => {
    const lead = canLead(primary) ? primary : sources.find(source => source.canLead !== false)?.id;
    const ids = [lead, ...(fallbackEnabled ? fallback : [])]
      .filter((value): value is string => Boolean(value && known(value)));
    return ids.filter((value, index) => ids.indexOf(value) === index);
  });
  const disabledSources = $derived(sources.filter(source => !enabledIds.includes(source.id)));
  const actionName = $derived(label.toLowerCase());

  function emit(next: string[]) {
    const leadIndex = next.findIndex(value => canLead(value));
    if (leadIndex < 0) return;
    const ordered = [next[leadIndex]!, ...next.filter((_, index) => index !== leadIndex)];
    const rest = ordered.slice(1);
    // Turning every fallback off keeps the remembered order for later.
    onchange(ordered[0]!, rest.length > 0, rest.length ? rest : fallback.filter(value => value !== ordered[0]));
  }
  function move(index: number, offset: -1 | 1) {
    const next = [...enabledIds];
    const target = index + offset;
    if (target < 0 || target >= next.length) return;
    [next[index], next[target]] = [next[target]!, next[index]!];
    emit(next);
  }
  function toggle(value: string, enabled: boolean) {
    emit(enabled ? [...enabledIds, value] : enabledIds.filter(item => item !== value));
  }
  function canMoveUp(index: number) {
    return index > 0 && (index > 1 || canLead(enabledIds[index]));
  }
  function canMoveDown(index: number) {
    return index < enabledIds.length - 1 && (index > 0 || canLead(enabledIds[1]));
  }
  function canDisable(value: string) {
    return enabledIds.filter(item => item !== value).some(item => canLead(item));
  }
</script>

<ol class="source-order" {id} aria-label={`${label} source order`}>
  {#each enabledIds as value, index (value)}
    {@const source = known(value)!}
    <li class="source-order-item" data-source={value}>
      <span class="source-order-position" aria-hidden="true">{index + 1}</span>
      <span class="source-order-name">{source.name}{#if source.note}<small>{source.note}</small>{/if}</span>
      <span class="source-order-actions">
        <button type="button" class="source-order-move" aria-label={`Move ${source.name} up`} disabled={!canMoveUp(index)} onclick={() => move(index, -1)}>↑</button>
        <button type="button" class="source-order-move" aria-label={`Move ${source.name} down`} disabled={!canMoveDown(index)} onclick={() => move(index, 1)}>↓</button>
        <input type="checkbox" class="setting-switch" role="switch" aria-label={`Use ${source.name} for ${actionName}`} checked disabled={!canDisable(value)} onchange={event => toggle(value, event.currentTarget.checked)} />
      </span>
    </li>
  {/each}
  {#each disabledSources as source (source.id)}
    <li class="source-order-item off" data-source={source.id}>
      <span class="source-order-position" aria-hidden="true">–</span>
      <span class="source-order-name">{source.name}<small>Off</small></span>
      <span class="source-order-actions">
        <input type="checkbox" class="setting-switch" role="switch" aria-label={`Use ${source.name} for ${actionName}`} checked={false} onchange={event => toggle(source.id, event.currentTarget.checked)} />
      </span>
    </li>
  {/each}
</ol>

<style>
  .source-order { display:grid; gap:4px; margin:8px 0 0; padding:0; list-style:none; }
  .source-order-item { display:flex; align-items:center; gap:10px; min-height:40px; padding:4px 8px; border:1px solid var(--line); border-radius:var(--preset-corner, 8px); background:var(--base, transparent); }
  .source-order-item.off { border-style:dashed; }
  .source-order-position { width:18px; flex:none; color:var(--muted); font-size:12px; text-align:center; }
  .source-order-name { flex:1; min-width:0; display:flex; flex-wrap:wrap; align-items:baseline; gap:2px 8px; color:var(--text); font-size:13px; }
  .source-order-name small { color:var(--muted); font-size:12px; }
  .source-order-actions { display:flex; align-items:center; gap:4px; flex:none; }
  .source-order-move { min-width:28px; min-height:28px; padding:0 6px; font-size:12px; }
  .source-order-actions .setting-switch { margin-left:8px; }
</style>
