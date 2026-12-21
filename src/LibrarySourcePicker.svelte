<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import { libraryCopySourceSelection } from "./lib/library";

  let { value, entity = false, inline = false, servers, onchange }: {
    value: string;
    /** Checkboxes drawn directly (inside the Sort & filter panel) instead of a dropdown. */
    inline?: boolean;
    entity?: boolean;
    servers: { jellyfin: boolean; subsonic: boolean };
    onchange: (value: string) => void;
  } = $props();

  const options = $derived([
    { id: "saved", label: "Local library" },
    ...(servers.jellyfin ? [{ id: "jellyfin", label: "Jellyfin" }] : []),
    ...(servers.subsonic ? [{ id: "subsonic", label: "Subsonic" }] : []),
  ]);
  const selectedIds = $derived(libraryCopySourceSelection(value));
  const explicit = $derived(selectedIds ? selectedIds.filter(id => options.some(option => option.id === id)) : []);
  const selected = $derived(selectedIds?.length === 0 ? [] : explicit.length ? explicit : options.map(option => option.id));
  const caption = $derived(selected.length === 0 ? "No sources"
    : selected.length === 1 ? (options.find(option => option.id === selected[0])?.label ?? "Local library")
    : selected.length === options.length ? "All sources"
    : options.filter(option => selected.includes(option.id)).map(option => option.label).join(" + "));
  let host: HTMLDivElement;
  let trigger: HTMLButtonElement;
  let open = $state(false);
  const id = $props.id();

  function toggle(source: string, checked: boolean) {
    const next = options.filter(option => option.id === source ? checked : selected.includes(option.id)).map(option => option.id);
    onchange(next.length === options.length ? (entity ? "" : "all")
      : next.length === 0 ? "none"
      : entity && next.length === 1 && next[0] === "saved" ? "__saved__" : next.join(","));
  }

  function onKeydown(event: KeyboardEvent) {
    if (!open || event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    open = false;
    trigger.focus();
  }
</script>

<svelte:window onclick={event => {
  if (open && event.target instanceof Node && !host.contains(event.target)) open = false;
}} onkeydown={onKeydown} />
{#if inline}
  <div class="library-source-inline" role="group" aria-label="Library sources">
    {#each options as option (option.id)}
      <label class="dropdown-option"><input type="checkbox" checked={selected.includes(option.id)} onchange={event => toggle(option.id, event.currentTarget.checked)} />{option.label}</label>
    {/each}
  </div>
{:else}
<div class="library-source-filter" bind:this={host} role="group" aria-label="Library sources">
  <span id={`${id}-caption`}>Sources</span>
  <button class="source-trigger dropdown-trigger" type="button" bind:this={trigger} aria-expanded={open} aria-controls={open ? id : undefined}
    aria-label={`Library sources, ${caption}`} title={caption} onclick={() => { open = !open; }}>
    <span>{caption}</span><MenuIcon name={open ? "arrow-up" : "arrow-down"} />
  </button>
  {#if open}
    <div class="source-menu dropdown-menu" id={id} role="group" aria-labelledby={`${id}-caption`}>
      {#each options as option (option.id)}
        <label class="dropdown-option">
          <input type="checkbox" checked={selected.includes(option.id)} onchange={event => toggle(option.id, event.currentTarget.checked)} />
          {option.label}
        </label>
      {/each}
    </div>
  {/if}
</div>
{/if}

<style>
  .library-source-inline { display: flex; flex-wrap: wrap; gap: 6px 14px; min-width: 0; }
  .library-source-inline label { display: flex; flex-direction: row; align-items: center; gap: 6px; margin: 0; min-height: 36px; font-size: 14px; }
  /* The app's own checkbox look (accent fill + tick), not the native green box. */
  .library-source-inline input { appearance: none; -webkit-appearance: none; flex: none; display: grid; place-items: center; width: 18px; height: 18px; margin: 0; padding: 0; border: 1px solid var(--line); border-radius: 5px; background: var(--base); }
  .library-source-inline input:checked { background: var(--accent); border-color: var(--accent); color: var(--accent-ink); }
  .library-source-inline input:checked::after { content: ""; width: 9px; height: 5px; margin-top: -2px; border-left: 2px solid var(--accent-ink); border-bottom: 2px solid var(--accent-ink); transform: rotate(-45deg); }
  .library-source-filter {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: 6px 8px;
    min-width: 0;
    font-size: .8rem;
  }
  .source-trigger {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-width: 125px;
    justify-self: start;
    max-width: 100%;
    padding: 5px 9px;
  }
  .source-trigger span { overflow: hidden; text-overflow: ellipsis; }
  .source-trigger :global(svg) { flex: none; width: 14px; height: 14px; color: var(--muted); }
  .source-menu {
    grid-column: 1 / -1;
    background: var(--surface, Canvas);
    box-shadow: none;
  }
  .source-menu label { flex-direction: row; margin: 0; }
  .source-menu input { flex: none; width: 15px; min-width: 0; height: 15px; margin: 0; accent-color: var(--accent); }
</style>
