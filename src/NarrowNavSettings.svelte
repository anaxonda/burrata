<script lang="ts">
  /** Settings → General (phone width): Forward and workspace tabs, off by default, next to the Tab bar editor. */
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { chromePrefs, setChromePref } from "./lib/chrome-prefs.svelte";
</script>

<SettingsDisclosure headingId="narrow-navigation-title" title="Navigation">
  <SettingRow label="Forward button" hint="Adds Forward to the page options (⋯). Back is always shown.">
    <input type="checkbox" class="setting-switch" role="switch" aria-label="Forward button" checked={chromePrefs.forward} onchange={event => setChromePref("forward", event.currentTarget.checked)} />
  </SettingRow>
  <SettingRow label="Tabs" hint="Adds New tab to the page options (⋯) and shows the tab strip when more than one tab is open.">
    <input type="checkbox" class="setting-switch" role="switch" aria-label="Tabs" checked={chromePrefs.tabs} onchange={event => setChromePref("tabs", event.currentTarget.checked)} />
  </SettingRow>
</SettingsDisclosure>
