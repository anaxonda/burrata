<script lang="ts">
  /** Settings -> Rows (device-local): what swiping a list row does, and the optional split long-press. */
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { rowGesturePrefs, SWIPE_ACTIONS, type SwipeAction } from "./lib/row-gesture-prefs.svelte";
</script>
<SettingsDisclosure headingId="row-gestures-title" title="Rows">
  <SettingRow label="Swipe a row right">
    <select value={rowGesturePrefs.swipeRight} onchange={event => rowGesturePrefs.set({ swipeRight: event.currentTarget.value as SwipeAction })}>
      {#each SWIPE_ACTIONS as action (action.id)}<option value={action.id}>{action.label}</option>{/each}
    </select>
  </SettingRow>
  <SettingRow label="Swipe a row left">
    <select value={rowGesturePrefs.swipeLeft} onchange={event => rowGesturePrefs.set({ swipeLeft: event.currentTarget.value as SwipeAction })}>
      {#each SWIPE_ACTIONS as action (action.id)}<option value={action.id}>{action.label}</option>{/each}
    </select>
  </SettingRow>
  <SettingRow label="Split long-press" hint="Left part of a row selects it; the right third opens its menu.">
    <input type="checkbox" checked={rowGesturePrefs.splitLongPress} onchange={event => rowGesturePrefs.set({ splitLongPress: event.currentTarget.checked, splitHintSeen: false })} />
  </SettingRow>
  <p class="settings-help">Off by default. Swipe actions in queue and playlist lists that remove rows keep their own left swipe.</p>
</SettingsDisclosure>
