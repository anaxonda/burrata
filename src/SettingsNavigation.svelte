<script lang="ts">
  import { capabilities } from "./lib/api";
  import { allowsSetting, type browserSettings, findSettings, settingsCategories, type SettingsCategory } from "./lib/settings-search";
  import SettingsCategoryIcon from "./SettingsCategoryIcon.svelte";

  let { active, rows, albumMode = false, desktop = true, soulseekConfigured = false, troubleshootingBadge = false, phone = false, home = false, summaries = {}, onchange }: {
    active: SettingsCategory;
    rows?: ReturnType<typeof browserSettings>;
    albumMode?: boolean;
    /** Phone: the Settings home list (search, then one row per category with a live summary) instead of a rail. */
    phone?: boolean;
    /** Phone only: true shows the list; false shows the open category's title bar with a back arrow. */
    home?: boolean;
    summaries?: Partial<Record<SettingsCategory, string>>;

    desktop?: boolean;
    soulseekConfigured?: boolean;
    /** YouTube support has an update (or looks outdated): mark Troubleshooting. */
    troubleshootingBadge?: boolean;
    onchange: (category: SettingsCategory, target?: string) => void;
  } = $props();
  let query = $state("");
  let searchInput: HTMLInputElement;
  const current = $derived(active);
  const categories = $derived(settingsCategories.filter(category => allowsSetting(rows, category.id)));
  const results = $derived(findSettings(query, desktop, phone, !capabilities().guest && !capabilities().webPlayback, !capabilities().web, !capabilities().guest && !capabilities().browserAudio, rows)
    .filter(setting => albumMode || setting.target !== "loudness-online-setting")
    .filter(setting => soulseekConfigured || setting.target !== "soulseek-policy-settings"));

  function openSetting(setting: (typeof results)[number]) {
    query = "";
    onchange(setting.category, setting.target);
  }

  function changeCategory(category: SettingsCategory) {
    query = "";
    onchange(category);
  }
</script>

{#if !phone || home}
<form class="settings-search" role="search" aria-label="Settings" onsubmit={event => {
  event.preventDefault();
  if (results[0]) openSetting(results[0]);
}}>
  <label class:has-text={Boolean(query)}>
    <span class="sr-only">Search settings</span>
    <input type="search" bind:this={searchInput} bind:value={query} placeholder="Find a setting" autocomplete="off"
      onkeydown={event => {
        if (event.key === "Escape" && query) {
          event.preventDefault();
          event.stopPropagation();
          query = "";
        }
      }} />
  </label>
  {#if query}<button type="button" class="settings-search-clear" aria-label="Clear settings search" title="Clear"
    onmousedown={event => event.preventDefault()} onclick={() => { query = ""; searchInput?.focus(); }}>✕</button>{/if}
</form>
{/if}
{#if query.trim()}
  {#if results.length}
    <p class="sr-only" role="status">{results.length} {results.length === 1 ? "setting" : "settings"} found.</p>
    <ul class="settings-search-results" aria-label="Matching settings">
      {#each results as setting (setting.target)}
        <li><button type="button" onclick={() => openSetting(setting)}>
          <span>{setting.label}</span>
          <small>{categories.find(category => category.id === setting.category)?.label}</small>
        </button></li>
      {/each}
    </ul>
  {:else}
    <p class="settings-search-empty" role="status">No matching settings.</p>
  {/if}
{/if}

{#if phone && home}
  {#if !query.trim()}<ul class="settings-home" aria-label="Settings categories">
    {#each categories as category (category.id)}
      <li><button type="button" class="settings-home-row" onclick={() => changeCategory(category.id)}>
        <span class="settings-home-icon"><SettingsCategoryIcon name={category.icon} /></span>
        <span class="settings-home-text">
          <span class="settings-home-name">{category.label}{#if category.id === "advanced" && troubleshootingBadge}<span class="nav-badge" role="img" aria-label="update available"></span>{/if}</span>
          <small>{summaries[category.id] || category.blurb}</small>
        </span>
        <span class="settings-home-chevron" aria-hidden="true">›</span>
      </button></li>
    {/each}
  </ul>{/if}
{:else if phone}
  <header class="settings-page-header">
    <h2>{categories.find(category => category.id === current)?.label}</h2>
  </header>
{:else}
  <nav class="settings-nav" aria-label="Settings categories">
    {#each categories as category}
      <button type="button" aria-current={current === category.id ? "page" : undefined}
        onclick={() => changeCategory(category.id)}><span class="settings-nav-icon"><SettingsCategoryIcon name={category.icon} size={18} /></span>{category.label}{#if category.id === "advanced" && troubleshootingBadge}<span class="nav-badge" role="img" aria-label="update available"></span>{/if}</button>
    {/each}
  </nav>
{/if}

<style>
  .settings-search { position: relative; display: flex; align-items: end; gap: 8px; margin: 0 0 12px; max-width: 34rem; }
  .settings-search label { flex: 1; min-width: 0; margin: 0; }
  .settings-search input { min-height: 38px; width: 100%; }
  .settings-search .has-text input { padding-right: 44px; }
  .settings-search-clear { position: absolute; bottom: 0; right: 0; width: 44px; height: 100%; min-height: 0; padding: 0; border: 0; background: transparent; color: var(--muted); }
  .settings-search input::-webkit-search-cancel-button { display: none; }
  .settings-search-results {
    display: grid;
    /* One column no wider than the list, so long labels wrap instead of running out of view. */
    grid-template-columns: minmax(0, 1fr);
    gap: 2px;
    max-width: 34rem;
    /* As tall as the window allows above the player, and never shorter than a few results. */
    max-height: max(8rem, min(28rem, calc(100dvh - 20rem)));
    overflow: auto;
    list-style: none;
    margin: -4px 0 12px;
    padding: 4px;
    border: 1px solid var(--line);
    border-radius: var(--preset-corner, 9px);
    background: var(--surface);
  }
  .settings-search-results button {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 4px 12px;
    width: 100%;
    height: auto;
    text-align: left;
    white-space: normal;
    overflow-wrap: anywhere;
    border-color: transparent;
  }
  /* With results open the column can be taller than a short window: let it scroll with the page, so the categories
     below the results can be reached instead of staying pinned under the player. */
  :global(.settings-side:has(.settings-search-results)) { position: static; }
  /* The phone page scrolls as one: no second scroll box inside it. */
  :global(.app-shell.phone) .settings-search-results { max-height: none; }
  .settings-search-results small, .settings-search-empty { color: var(--muted); }
  .settings-nav { display: grid; gap: 2px; align-content: start; }
  .settings-nav > button { display: flex; align-items: center; gap: 10px; justify-content: flex-start; text-align: left; width: 100%; background: transparent; color: var(--muted); font-size: 13px; }
  .settings-nav > button:hover:not(:disabled) { background: var(--raised); color: var(--text); }
  .settings-nav > button[aria-current="page"] { background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--text); font-weight: 650; }
  .settings-nav-icon { display: inline-grid; place-items: center; opacity: .85; }
  .nav-badge { display: inline-block; width: 8px; height: 8px; margin-left: 6px; border-radius: 50%; background: var(--accent); vertical-align: middle; }
  .settings-home { list-style: none; margin: 0 0 16px; padding: 0; display: grid; gap: 2px; }
  .settings-home-row { display: flex; align-items: center; gap: 14px; width: 100%; min-height: 64px; padding: 8px 12px; text-align: left; white-space: normal; background: transparent; border-radius: var(--preset-corner, 12px); font-weight: 400; }
  .settings-home-row:hover:not(:disabled) { background: var(--raised); }
  .settings-home-icon { flex: none; display: grid; place-items: center; width: 40px; height: 40px; border-radius: var(--preset-corner, 12px); background: var(--button-fill); color: var(--accent); }
  .settings-home-text { flex: 1; min-width: 0; display: grid; gap: 2px; }
  .settings-home-name { font-size: 15px; font-weight: 600; }
  .settings-home-text small { color: var(--muted); font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .settings-home-chevron { flex: none; color: var(--muted); font-size: 22px; }
  /* The phone header already names the category; the heading stays for screen readers. */
  .settings-page-header { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
  .settings-page-header h2 { margin: 0; font-size: 18px; }
  @media (max-height: PHONE_SHORT_MAX_HEIGHT) {
    .settings-search { margin-bottom: 6px; max-width: none; }
    .settings-search input { min-height: 34px; }
    .settings-home { grid-template-columns: repeat(auto-fit, minmax(max(180px, calc(50% - 2px)), 1fr)); }
    .settings-home-row { min-height: 52px; }
  }
</style>
