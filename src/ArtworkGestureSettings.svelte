<script lang="ts">
  /** Settings (device-local): double tap on the Now Playing artwork. Offered wherever there is a touchscreen. */
  import SettingChoice from "./SettingChoice.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { artworkGesturePrefs, SIDE_TAP_ACTIONS, SKIP_SECONDS, type SideTapAction } from "./lib/artwork-gesture-prefs.svelte";

  let { phone = false }: { phone?: boolean } = $props();
  const touch = typeof navigator !== "undefined" && navigator.maxTouchPoints > 0;
</script>
{#if phone || touch}
  <SettingsDisclosure headingId="artwork-gestures-title" title="Artwork">
    <SettingRow label="Double tap on artwork" hint="In Now Playing. The middle plays or pauses.">
      <input type="checkbox" class="setting-switch" role="switch" aria-label="Double tap on artwork" checked={artworkGesturePrefs.doubleTap} onchange={event => artworkGesturePrefs.set({ doubleTap: event.currentTarget.checked })} />
    </SettingRow>
    <SettingRow label="Double tap on the sides" wrap={false}>
      <SettingChoice label="Double tap on the sides" disabled={!artworkGesturePrefs.doubleTap} value={artworkGesturePrefs.sides} options={SIDE_TAP_ACTIONS.map(action => ({ value: action.id, label: action.label }))} onchange={value => artworkGesturePrefs.set({ sides: value as SideTapAction })} />
    </SettingRow>
    {#if artworkGesturePrefs.sides === "skip"}
      <SettingRow label="Skip by" wrap={false}>
        <SettingChoice label="Skip by" disabled={!artworkGesturePrefs.doubleTap} value={artworkGesturePrefs.skipSeconds} options={SKIP_SECONDS.map(seconds => ({ value: seconds, label: `${seconds} seconds` }))} onchange={value => artworkGesturePrefs.set({ skipSeconds: Number(value) })} />
      </SettingRow>
    {/if}
  </SettingsDisclosure>
{/if}
