<script lang="ts">
  import DownloadWhereSource from "../../../../src/DownloadWhereSource.svelte";
  import LinkedMatchPicker from "../../../../src/LinkedMatchPicker.svelte";
  let destination = $state<"device" | "server">("server");
  let source = $state<"best" | "slskd" | "youtube" | "bandcamp" | "soundcloud" | "monochrome">("slskd");
  let pick = $state<{ key: string } | null>(null);
</script>
<dialog open class="download-dialog" aria-label="Download destination" style="position:static;margin:12px auto;max-width:560px;width:calc(100vw - 24px);display:block">
  <h3>Download Bewitched</h3>
  <DownloadWhereSource bind:destination bind:source serverName="junco" />
  <p>The server looks on Soulseek. Follow the import in Downloads.</p>
  <button type="button" class="choose-match" aria-expanded="true">Let the server choose</button>
  <LinkedMatchPicker track={{ artist: "Rita Payés", title: "Bewitched" }} {source} serverName="junco" onPick={c => pick = c} />
  <footer><button>Cancel</button> <button class="primary">Download</button></footer>
</dialog>
