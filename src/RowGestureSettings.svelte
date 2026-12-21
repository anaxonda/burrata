<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  /** Settings -> Rows (device-local): what swiping a list row does, and the optional split long-press. */
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { rowGesturePrefs, SWIPE_ACTIONS, type SwipeAction } from "./lib/row-gesture-prefs.svelte";
</script>
<SettingsDisclosure headingId="row-gestures-title" title="Rows">
  <SettingRow label="Swipe a row right">
    <SettingChoice label="Swipe a row right" value={rowGesturePrefs.swipeRight} options={SWIPE_ACTIONS.map(action => ({ value: action.id, label: action.label }))} onchange={value => rowGesturePrefs.set({ swipeRight: value as SwipeAction })} />
  </SettingRow>
  <SettingRow label="Swipe a row left">
    <SettingChoice label="Swipe a row left" value={rowGesturePrefs.swipeLeft} options={SWIPE_ACTIONS.map(action => ({ value: action.id, label: action.label }))} onchange={value => rowGesturePrefs.set({ swipeLeft: value as SwipeAction })} />
  </SettingRow>
  <SettingRow label="Split long-press" hint="Left part of a row selects it; the right third opens its menu.">
    <input type="checkbox" class="setting-switch" role="switch" checked={rowGesturePrefs.splitLongPress} onchange={event => rowGesturePrefs.set({ splitLongPress: event.currentTarget.checked, splitHintSeen: false })} />
  </SettingRow>
  <p class="settings-group-hint">Off by default. Swipe actions in queue and playlist lists that remove rows keep their own left swipe.</p>
</SettingsDisclosure>
