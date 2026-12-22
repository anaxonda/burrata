<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  // Settings line under "Monochrome (lossless)": shown only while there is no valid session.
  let { call, revision = 0 }: { call: <T>(command: string) => Promise<T>; revision?: number } = $props();
  let verified = $state<boolean | null>(null);
  let error = $state("");
  $effect(() => {
    void revision;
    let current = true;
    void call<{ verified: boolean }>("get_monochrome_verification")
      .then(status => { if (current) { verified = status.verified; error = ""; } })
      .catch(() => { if (current) verified = null; });
    return () => { current = false; };
  });
  function renew() {
    error = "";
    void call("open_monochrome_verification").catch(reason => { error = String(reason); });
  }
</script>

{#if verified === false}
  <SettingRow label="No active session" hint={error || "Songs play from your next source until you renew it."} indent wrap={false}>
    <button type="button" onclick={renew}>Renew</button>
  </SettingRow>
{/if}
