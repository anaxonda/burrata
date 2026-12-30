<script lang="ts">
  import { onMount } from "svelte";
  import { call, capabilities } from "./lib/api";
  import { inAndroidApp } from "./lib/android-app";
  import SettingRow from "./SettingRow.svelte";

  type Update = { enabled: boolean; version: string | null; tag: string | null; retryAfterMs?: number };
  const caps = capabilities();
  const server = caps.web && !caps.embedded;
  let update = $state<Update | null>(null);
  let busy = $state(false);
  let message = $state("");
  let loaded = $state(false);
  let cooling = $state(false);
  let timer: ReturnType<typeof setTimeout>;
  let revision = 0;

  function pause(ms: number) {
    clearTimeout(timer);
    cooling = ms > 0;
    if (cooling) timer = setTimeout(() => cooling = false, ms);
  }
  const paused = "Wait a minute between checks.";

  async function refresh() {
    if (busy) return;
    const request = ++revision;
    const status = await call<Update | null>("burrata_update_status").catch(() => null);
    if (request !== revision) return;
    update = typeof status?.enabled === "boolean" ? status : null;
    if (update?.retryAfterMs != null) pause(update.retryAfterMs);
    loaded = true;
    message = "";
  }

  onMount(() => {
    if (caps.guest) return;
    void refresh();
    window.addEventListener("focus", refresh);
    return () => {
      revision++;
      window.removeEventListener("focus", refresh);
      clearTimeout(timer);
    };
  });

  async function change(action: "enable" | "disable" | "hide" | "check") {
    if (busy || !update) return;
    busy = true;
    revision++;
    message = "";
    if (action === "check") pause(60_000);
    try {
      const result = await call<Update>("burrata_update", action === "hide" ? { action, version: update.version } : { action });
      if (!result) throw new Error();
      update = result;
      if (action === "check" && !result.version) message = "You have the latest version.";
    } catch (error) {
      if (action === "check" && ((error as {code?: string})?.code === "RATE_LIMITED" || String(error).includes(paused))) {
        busy = false;
        await refresh();
        return;
      }
      message = action === "check" ? "Could not check. Try again later." : "Could not change update settings.";
    } finally {
      busy = false;
    }
  }

  const releaseUrl = (tag: string) => "https://github.com/anaxonda/burrata/releases/tag/" + encodeURIComponent(tag);
  function openRelease(tag: string) {
    const url = releaseUrl(tag);
    void call("open_external_url", { url }).catch(() => message = "Could not open the release page.");
  }
</script>

{#if !caps.guest}
  <section class="settings-card" id="burrata-update-setting" tabindex="-1">
    <SettingRow label="Check for new Burrata versions" info="When enabled, Burrata asks GitHub for the latest version once a day. Check now asks GitHub even on metered networks or when daily checks are off. GitHub sees your IP address. No library data is sent. Updates aren't installed automatically.">
      {#if update}
        <input class="setting-switch" type="checkbox" role="switch" checked={update.enabled} disabled={busy}
          onchange={(event) => {
            const enabled = event.currentTarget.checked;
            event.currentTarget.checked = !enabled;
            void change(enabled ? "enable" : "disable");
          }} />
      {:else if loaded}
        <small>Update status unavailable.</small>
      {/if}
    </SettingRow>
    <div class="actions">
      <button disabled={busy || cooling || !update} onclick={() => void change("check")}>Check now</button>
      {#if update?.version && update.tag}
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
    {#if message}<small role="status">{message}</small>
    {:else if cooling && !busy}<small role="status">{paused}</small>{/if}
  </section>
{/if}

<style>
  .actions { display: flex; align-items: center; flex-wrap: wrap; gap: .6rem; }
</style>
