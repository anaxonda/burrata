<script lang="ts">
  /** Settings -> Appearance (device-local): movement of pages, menus and popups. */
  import SettingRow from "./SettingRow.svelte";
  import { animationPrefs } from "./lib/animation-prefs.svelte";
</script>

<SettingRow label="Animations" hint="For pages, menus and popups; Now Playing effects have their own switches.">
  <input type="checkbox" class="setting-switch" role="switch" id="animations-setting" aria-label="Animations" checked={animationPrefs.on} onchange={event => animationPrefs.set(event.currentTarget.checked)} />
</SettingRow>
