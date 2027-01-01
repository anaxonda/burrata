<script lang="ts">
  import AnimationSetting from "./AnimationSetting.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import type { Snippet } from "svelte";
  import { readName, saveName } from "./lib/device-name";
  import { DEFAULT_PRINT_THEME, PRINT_CORNERS, PRINT_PALETTES, type PrintTheme } from "./lib/print-theme";

  let { theme, onTheme, printTheme, onPrintTheme, display, hostTools, children }: {
    theme: string;
    onTheme: (value: string) => void;
    printTheme: PrintTheme;
    onPrintTheme: (value: PrintTheme) => void;
    display?: Snippet;
    hostTools: boolean;
    children?: Snippet;
  } = $props();

  let printSwitch: HTMLInputElement;
  function choose(value: string) {
    if (!hostTools) {
      try { localStorage.setItem("burrata.guest.theme", value); } catch { /* storage unavailable */ }
    }
    onTheme(value);
  }

  function resetPrintTheme() {
    onPrintTheme({ ...DEFAULT_PRINT_THEME });
    printSwitch?.focus();
  }
</script>

<SettingsDisclosure headingId="appearance-settings-title" title="Appearance">
  {@render display?.()}
  <SettingRow label="Theme" hint={printTheme.enabled ? "Used when Print theme is off." : ""}><SettingChoice id="appearance-theme" label="Theme" value={theme} options={[{value:"dark",label:"Dark"},{value:"light",label:"Light"},{value:"system",label:"System"}]} onchange={choose} /></SettingRow>
  <SettingRow label="Print theme" hint="High-contrast paper and ink colors on this device.">
    <input bind:this={printSwitch} id="appearance-print-theme" type="checkbox" class="setting-switch" role="switch" aria-label="Print theme" checked={printTheme.enabled}
      onchange={event => onPrintTheme({ ...printTheme, enabled: event.currentTarget.checked })} />
  </SettingRow>
  {#if printTheme.enabled}
    <SettingRow label="Print palette" indent>
      <select aria-label="Print palette" value={printTheme.palette} onchange={event => {
        const choice = PRINT_PALETTES.find(option => option.value === event.currentTarget.value);
        if (choice) onPrintTheme({ ...printTheme, palette: choice.value });
      }}>
        {#each PRINT_PALETTES as { value, label } (value)}<option {value}>{label}</option>{/each}
      </select>
    </SettingRow>
    <SettingRow label="Button corners" indent>
      <select aria-label="Button corners" value={printTheme.corners} onchange={event => {
        const choice = PRINT_CORNERS.find(option => option.value === event.currentTarget.value);
        if (choice) onPrintTheme({ ...printTheme, corners: choice.value });
      }}>
        {#each PRINT_CORNERS as { value, label } (value)}<option {value}>{label}</option>{/each}
      </select>
    </SettingRow>
    <SettingRow label="Print theme defaults" indent wrap={false}>
      <button type="button" aria-label="Reset print theme" onclick={resetPrintTheme}>Reset</button>
    </SettingRow>
  {/if}
  <AnimationSetting />
  {#if hostTools}
    {@render children?.()}
  {:else}
    <SettingRow label="This device's name">
      <input id="guest-device-name" aria-label="Device name" value={readName()} maxlength="60" onchange={event => saveName(event.currentTarget.value)} />
    </SettingRow>
  {/if}
</SettingsDisclosure>
