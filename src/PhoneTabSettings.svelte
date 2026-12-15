<script lang="ts">
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  /** Settings → Tab bar (phone): which tabs the bottom bar shows, and in what order. */
  import { fixed, moveTab, optionalTabs, setTabEnabled, tabsFull, TAB_LIMIT_NOTE, MAX_TABS, type PhoneTab } from "./lib/phone-navigation";
  import { dragReorder } from "./lib/phone-reorder";
  import SettingRow from "./SettingRow.svelte";
  let { tabs, onChange, open = false, onOpen, onClose }: { tabs: PhoneTab[]; onChange: (tabs: PhoneTab[]) => void; open?: boolean; onOpen: () => void; onClose: () => void } = $props();
  const available = $derived(optionalTabs.filter(option => !tabs.some(tab => tab.id === option.id)));
  const full = $derived(tabsFull(tabs));
</script>

{#if !open}
<SettingsDisclosure class="phone-tab-row" headingId="tab-bar-settings-title" title="Tab bar">
  <SettingRow label="Tabs in the bar" hint={tabs.map(tab => tab.label).join(", ")} wrap={false}>
    <button type="button" class="phone-tab-open" aria-label="Edit the tab bar" onclick={onOpen}>Edit ›</button>
  </SettingRow>
</SettingsDisclosure>
{:else}
<section class="settings-group phone-tab-editor phone-tab-page" aria-label="Tab bar">
  <header class="phone-tab-page-header"><button type="button" class="phone-tab-back" aria-label="Back to Settings" onclick={onClose}>←</button><h2>Tab bar</h2></header>
  <p class="tab-bar-note">Choose up to {MAX_TABS} tabs. Drag a row by its handle to reorder.</p>
  <div class="tab-bar-list" aria-label="Tabs in the bar">
    {#each tabs as tab (tab.id)}
      <div data-reorder-row class="tab-bar-row">
        <span class="drag-handle" role="img" aria-label={"Drag to reorder " + tab.label} use:dragReorder={{ onMove: (from, to) => onChange(moveTab(tabs, from, to)) }}>⠿</span>
        <label><input type="checkbox" checked disabled={fixed(tab.id)} aria-label={tab.label} onchange={() => onChange(setTabEnabled(tabs, tab.id, false))} /><span>{tab.label}</span>{#if fixed(tab.id)}<small>Always on</small>{/if}</label>
      </div>
    {/each}
  </div>
  {#if available.length}
    <div class="tab-bar-list" aria-label="More tabs">
      {#each available as tab (tab.id)}
        <div class="tab-bar-row">
          <span class="drag-handle placeholder" aria-hidden="true"></span>
          <label><input type="checkbox" checked={false} disabled={full} aria-label={tab.label} onchange={() => onChange(setTabEnabled(tabs, tab.id, true))} /><span>{tab.label}</span></label>
        </div>
      {/each}
    </div>
  {/if}
  {#if full}<p class="tab-bar-note" role="status">{TAB_LIMIT_NOTE}</p>{/if}
</section>
{/if}

<style>
  .phone-tab-editor .tab-bar-list { display: grid; grid-template-columns: minmax(0, 1fr); }
  .phone-tab-editor .tab-bar-row { display: flex; flex-direction: row; align-items: center; gap: 4px; min-height: 48px; }
  .phone-tab-editor .tab-bar-row label { display: flex; flex: 1; flex-direction: row; align-items: center; gap: 12px; min-height: 48px; min-width: 0; margin: 0; }
  .phone-tab-editor .tab-bar-row label span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .phone-tab-editor .tab-bar-row small { flex: none; color: var(--muted); }
  .phone-tab-editor .tab-bar-row input { width: 22px; min-width: 22px; height: 22px; min-height: 22px; flex: none; margin: 0; padding: 0; }
  .phone-tab-editor .placeholder { flex: none; width: 44px; }
  .phone-tab-page-header { display: flex; align-items: center; gap: 8px; }
  .phone-tab-page-header h2 { margin: 0; flex: 1; text-align: start; }
  .phone-tab-page { border: 0; background: none; box-shadow: none; padding: 0; }
  .phone-tab-back { min-width: 44px; min-height: 44px; flex: none; padding: 0 12px; }
  .phone-tab-editor .tab-bar-note { margin: 4px 0 8px; color: var(--muted); font-size: 13px; }
</style>
