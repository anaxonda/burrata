<script lang="ts">
  import { connectRemote } from "./lib/android-app";

  let link = $state("");
  let error = $state("");
  function connect(): void {
    error = connectRemote(link);
    if (!error) link = "";
  }
</script>

<section class="settings-group" aria-labelledby="android-remote-title">
  <h2 id="android-remote-title">Connect to another Burrata</h2>
  <p class="settings-group-hint">Opens the Burrata server on your computer or another phone in this app. On that device choose Share on network, then Pair, and paste the link it shows. Press Back on its first screen to return to this phone.</p>
  <form class="setting-row" onsubmit={(event) => { event.preventDefault(); connect(); }}>
    <input aria-label="Pairing link" placeholder="burrata://pair?… or https://…#pair=CODE" bind:value={link} autocomplete="off" autocapitalize="off" spellcheck="false" />
    <button type="submit" disabled={!link.trim()}>Connect</button>
  </form>
  {#if error}<p role="alert" class="settings-error">{error}</p>{/if}
</section>
