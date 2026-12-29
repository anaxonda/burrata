<script lang="ts">
  import { onMount } from "svelte";
  import { call, capabilities } from "./lib/api";
  import { inAndroidApp } from "./lib/android-app";
  import SettingRow from "./SettingRow.svelte";

  type Update = { enabled: boolean; version: string | null; tag: string | null };
  const caps = capabilities();
  const server = caps.web && !caps.embedded;
  let update = $state<Update | null>(null);
  let busy = $state(false);
  let error = $state("");

  onMount(() => {
    if (caps.guest) return;
    void call<Update>("burrata_update_status")
      .then(status => update = status)
      .catch(() => {});
  });

  async function change(action: "enable" | "disable" | "hide" | "check") {
    if (busy || !update) return;
    busy = true;
    error = "";
    try {
      update = await call<Update>("burrata_update", action === "hide" ? { action, version: update.version } : { action });
    } catch {
      error = "Could not change update settings.";
    } finally {
      busy = false;
    }
  }

  const releaseUrl = (tag: string) => "https://github.com/anaxonda/burrata/releases/tag/" + encodeURIComponent(tag);
  function openRelease(tag: string) {
    const url = releaseUrl(tag);
    void call("open_external_url", { url }).catch(() => error = "Could not open the release page.");
  }
</script>

{#if !caps.guest}
  <section class="settings-card" id="burrata-update-setting" tabindex="-1">
    <SettingRow label="Check for new Burrata versions" info="Once a day, Burrata asks GitHub for the latest version. Nothing about you or your library is sent. Updates aren't installed automatically.">
      <input class="setting-switch" type="checkbox" role="switch" checked={update?.enabled ?? false} disabled={busy || !update}
        onchange={(event) => {
          const enabled = event.currentTarget.checked;
          event.currentTarget.checked = !enabled;
          void change(enabled ? "enable" : "disable");
        }} />
    </SettingRow>
    <div class="actions">
      <button disabled={busy || !update?.enabled} onclick={() => void change("check")}>Check now</button>
      {#if update?.enabled && update.version && update.tag}
        {@const tag = update.tag}
        <span>Burrata {update.version} is available{server ? " on this server" : ""}</span>
        {#if inAndroidApp()}
          <a href={releaseUrl(tag)} rel="noreferrer">What's new</a>
        {:else}
          <button onclick={() => openRelease(tag)}>What's new</button>
        {/if}
        <button disabled={busy} onclick={() => void change("hide")}>Hide</button>
      {/if}
    </div>
    {#if error}<small>{error}</small>{/if}
  </section>
{/if}

<style>
  .actions { display: flex; align-items: center; flex-wrap: wrap; gap: .6rem; }
</style>
