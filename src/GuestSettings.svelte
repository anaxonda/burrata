<script lang="ts">
  import AnimationSetting from "./AnimationSetting.svelte";
  import ArtworkGestureSettings from "./ArtworkGestureSettings.svelte";
  import LyricsLookupSettings from "./LyricsLookupSettings.svelte";
  /** A browser guest's settings: only what is stored in this browser. Nothing is sent to the host. */
  let { theme, onTheme, tempoSetting, display }: { tempoSetting?: import("svelte").Snippet; display?: import("svelte").Snippet; theme: string; onTheme: (value: "dark" | "light" | "system") => void } = $props();
  const nameKey = "burrata.guest.deviceName";
  let name = $state((() => { try { return localStorage.getItem(nameKey) ?? ""; } catch { return ""; } })());
  function saveName() { try { localStorage.setItem(nameKey, name.trim()); } catch { /* storage unavailable */ } }
</script>

<section class="settings guest-settings" aria-label="Settings">
  <h2>Settings</h2>
  <p class="guest-settings-note">These are kept in this browser only.</p>
  <label>Theme
    <select aria-label="Theme" value={theme} onchange={event => onTheme(event.currentTarget.value as "dark" | "light" | "system")}>
      <option value="system">System</option><option value="dark">Dark</option><option value="light">Light</option>
    </select>
  </label>
  {@render display?.()}
  <AnimationSetting />
  {@render tempoSetting?.()}
  <label>This device's name
    <input aria-label="Device name" bind:value={name} maxlength="60" onchange={saveName} />
  </label>
  <ArtworkGestureSettings />
  <LyricsLookupSettings />
</section>

<style>
  .guest-settings { display: grid; gap: 12px; padding: 16px; max-width: 32rem; align-content: start; }
  .guest-settings label { display: grid; gap: 4px; }
  /* The phone header already says Settings. */
  :global(.app-shell.phone) .guest-settings h2 { display: none; }
  .guest-settings-note { margin: 0; color: var(--muted); font-size: 12px; }
</style>
