<script lang="ts">
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import { onMount } from "svelte";
  import { capabilities } from "./lib/api";
  import { inAndroidApp } from "./lib/android-app";
  import { installHint, isStandalone, sharedInstallPrompt } from "./lib/install-app";

  /** Settings → "Install Burrata": add the web player to the home screen. Browser only. */
  const browser = capabilities().web === true && capabilities().tauri !== true && !inAndroidApp();
  const prompt = sharedInstallPrompt();
  let available = $state(false);
  let standalone = $state(false);
  let note = $state("");
  const hint = $derived(installHint({
    browser,
    userAgent: navigator.userAgent,
    maxTouchPoints: navigator.maxTouchPoints ?? 0,
    standalone,
    promptAvailable: available,
  }));

  onMount(() => {
    standalone = isStandalone();
    const media = window.matchMedia?.("(display-mode: standalone)");
    const sync = () => { standalone = isStandalone(); };
    media?.addEventListener?.("change", sync);
    const off = prompt.subscribe(() => { available = prompt.available(); });
    available = prompt.available();
    return () => { media?.removeEventListener?.("change", sync); off(); };
  });

  async function install() {
    note = (await prompt.install()) ? "Burrata was added to your home screen." : "";
  }
</script>

{#if hint.kind !== "none"}
  <SettingsDisclosure class="install-app" headingId="install-app-title" title="Install Burrata">
    {#if hint.kind === "prompt"}
      <p>Add Burrata to your home screen to open it like an app, full screen.</p>
      <button type="button" onclick={() => void install()}>Install Burrata</button>
    {:else}
      <p>To add Burrata to your home screen, tap the Share button in Safari, then choose <strong>Add to Home Screen</strong>.</p>
    {/if}
    {#if note}<p role="status">{note}</p>{/if}
  </SettingsDisclosure>
{/if}
