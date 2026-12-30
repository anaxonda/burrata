<script lang="ts">
  import AnimationSetting from "./AnimationSetting.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import type { Snippet } from "svelte";

  let { theme, onTheme, display, hostTools, children }: {
    theme: string; onTheme: (value: string) => void; display?: Snippet; hostTools: boolean; children?: Snippet;
  } = $props();
  const nameKey = "burrata.guest.deviceName";
  function readName() { try { return localStorage.getItem(nameKey) ?? ""; } catch { return ""; } }
  function saveName(name: string) { try { localStorage.setItem(nameKey, name.trim()); } catch { /* storage unavailable */ } }
  function choose(value: string) {
    if (!hostTools) {
      try { localStorage.setItem("burrata.guest.theme", value); } catch { /* storage unavailable */ }
    }
    onTheme(value);
  }
</script>

<SettingsDisclosure headingId="appearance-settings-title" title="Appearance">
  {@render display?.()}
  <SettingRow label="Theme"><SettingChoice id="appearance-theme" label="Theme" value={theme} options={[{value:"dark",label:"Dark"},{value:"light",label:"Light"},{value:"system",label:"System"}]} onchange={choose} /></SettingRow>
  <AnimationSetting />
  {#if hostTools}
    {@render children?.()}
  {:else}
    <SettingRow label="This device's name">
      <input id="guest-device-name" aria-label="Device name" value={readName()} maxlength="60" onchange={event => saveName(event.currentTarget.value)} />
    </SettingRow>
  {/if}
</SettingsDisclosure>
