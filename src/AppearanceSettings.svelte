<script lang="ts">
  import AnimationSetting from "./AnimationSetting.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import type { Snippet } from "svelte";
  import { INTERFACE_FONTS, type InterfaceFont } from "./lib/interface-font";
  import { readName, saveName } from "./lib/device-name";
  import { APPEARANCE_PRESETS, DEFAULT_PRINT_THEME, PRINT_CORNERS, PRINT_PALETTES, type PrintTheme } from "./lib/print-theme";

  let { theme, onTheme, printTheme, onPrintTheme, interfaceFont = "theme", onInterfaceFont, desktopSidebar, display, hostTools, children }: {
    theme: string;
    onTheme: (value: string) => void;
    printTheme: PrintTheme;
    onPrintTheme: (value: PrintTheme) => void;
    interfaceFont?: InterfaceFont;
    onInterfaceFont?: (value: InterfaceFont) => void;
    desktopSidebar?: { hidden: boolean; setHidden: (hidden: boolean) => void };
    display?: Snippet;
    hostTools: boolean;
    children?: Snippet;
  } = $props();

  const themeOptions = [
    { value: "system", label: "System" },
    { value: "dark", label: "Dark" },
    { value: "light", label: "Light" },
    { value: "print", label: "Print" },
    ...APPEARANCE_PRESETS,
  ];
  const selectedTheme = $derived(printTheme.enabled ? "print" : printTheme.preset ?? theme);

  function choose(value: string) {
    const preset = APPEARANCE_PRESETS.find(option => option.value === value);
    if (value === "print" || preset) {
      onPrintTheme({ ...printTheme, enabled: value === "print", preset: preset?.value });
      return;
    }
    if (printTheme.enabled || printTheme.preset) onPrintTheme({ ...printTheme, enabled: false, preset: undefined });
    if (value === theme) return;
    if (!hostTools) {
      try { localStorage.setItem("burrata.guest.theme", value); } catch { /* storage unavailable */ }
    }
    onTheme(value);
  }

  function resetPrintTheme() {
    onPrintTheme({ ...DEFAULT_PRINT_THEME });
    document.getElementById("appearance-theme")?.focus();
  }
</script>

<SettingsDisclosure headingId="appearance-settings-title" title="Appearance">
  {@render display?.()}
  <SettingRow label="Theme" hint={selectedTheme === "okabe-ito" ? "Follows your Dark, Light, or System setting." : ""} wrap={false}>
    <SettingChoice id="appearance-theme" label="Theme" wrapValue value={selectedTheme} options={themeOptions} onchange={choose} />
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
  {#if onInterfaceFont}
    <SettingRow label="Interface font" wrap={false}>
      <SettingChoice id="appearance-font" label="Interface font" wrapValue value={interfaceFont} options={INTERFACE_FONTS}
        onchange={value => {
          const choice = INTERFACE_FONTS.find(option => option.value === value);
          if (choice) onInterfaceFont?.(choice.value);
        }} />
    </SettingRow>
  {/if}
  {#if desktopSidebar}
    <SettingRow label="Hide sidebar" hint="Show it again from the page toolbar.">
      <input type="checkbox" role="switch" id="appearance-hide-sidebar" class="setting-switch" aria-label="Hide sidebar"
        checked={desktopSidebar.hidden} onchange={event => desktopSidebar?.setHidden(event.currentTarget.checked)} />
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
