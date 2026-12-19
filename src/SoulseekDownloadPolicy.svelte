<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  let { unavailable = "continue", upgrade = false, inSourceOrder = false, onchange }: {
    unavailable?: "continue" | "wait"; upgrade?: boolean; inSourceOrder?: boolean;
    onchange: (unavailable: "continue" | "wait", upgrade: boolean) => void;
  } = $props();
</script>

<div class="soulseek-policy">
  <SettingRow label="When Soulseek has no match" hint={inSourceOrder ? "" : "Add Soulseek to Download from to enable waiting."} infoLabel="About waiting for a Soulseek source" info="Sources before Soulseek are tried normally. Wait keeps the recording in Downloads and checks Soulseek again while Burrata is open; sources after Soulseek are held. Waiting uses no transfer slot. Other recordings continue downloading. Matching rules stay attached to the request. Checks use the slskd connection in Settings → Connections.">
    <select id="soulseek-unavailable" value={unavailable} disabled={!inSourceOrder}
      onchange={(event) => onchange(event.currentTarget.value as "continue" | "wait", upgrade)}>
      <option value="continue">Continue to the next source</option>
      <option value="wait">Wait for Soulseek</option>
    </select>
  </SettingRow>
  <SettingRow label="Keep looking for a lossless copy" infoLabel="About lossless upgrade checks" info="After a permitted lossy download, check Soulseek for a lossless copy of the same recording, independently of source order. Your saved copy stays playable until a validated upgrade is ready. Uncertain matches need review. MP3 output and chapter downloads are excluded. Checks pause when Burrata closes; you can pause or cancel them in Downloads. Checks use your configured slskd connection.">
    <input type="checkbox" class="setting-switch" role="switch" checked={upgrade}
      onchange={(event) => onchange(unavailable, event.currentTarget.checked)} />
  </SettingRow>
</div>
