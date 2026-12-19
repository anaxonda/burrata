<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  type Visibility = { spotify?: boolean; youtube?: boolean };
  let { value = {}, onChange }: {
    value?: Visibility;
    onChange: (value: { spotify: boolean; youtube: boolean }) => void;
  } = $props();

  function update(provider: "spotify" | "youtube", enabled: boolean) {
    onChange({
      spotify: provider === "spotify" ? enabled : Boolean(value.spotify),
      youtube: provider === "youtube" ? enabled : Boolean(value.youtube),
    });
  }
</script>

<section class="account-playlist-settings" aria-labelledby="account-playlist-settings-title">
  <header>
    <h3 id="account-playlist-settings-title">Playlists in the sidebar</h3>
    <p>Show playlists from connected accounts in the sidebar. Search remains available separately.</p>
  </header>
  <SettingRow label="Show Spotify playlists"><input type="checkbox" class="setting-switch" role="switch" checked={Boolean(value.spotify)} onchange={event => update("spotify", event.currentTarget.checked)} /></SettingRow>
  <SettingRow label="Show YouTube playlists"><input type="checkbox" class="setting-switch" role="switch" checked={Boolean(value.youtube)} onchange={event => update("youtube", event.currentTarget.checked)} /></SettingRow>
</section>

<style>
  .account-playlist-settings { display:grid; gap:9px; }
  header { display:grid; gap:4px; }
  h3 { margin:0; font-size:14px; }
  p { margin:0; color:var(--muted); font-size:12px; }
  .account-playlist-settings .settings-option { margin:0; padding:6px 0; color:var(--text); font-size:13px; }
</style>
