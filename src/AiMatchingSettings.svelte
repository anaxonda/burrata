<script lang="ts">
  // "Ask AI when a song isn't found": off by default; uses the AI connection of Services & API keys.
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { aiMatchingAskOptions, aiMatchingPlayOptions, defaultAiMatching, withAskAfter } from "./lib/ai-matching";
  import type { AiMatching } from "./lib/types";

  let { value = defaultAiMatching, connected, onchange, onConnect }: {
    value?: AiMatching;
    /** An AI connection with a key exists. */
    connected: boolean;
    onchange: (value: AiMatching) => void;
    onConnect: () => void;
  } = $props();
</script>

<SettingRow label="Ask AI when a song isn't found" hint="When the normal search finds no verified match, or takes long." infoLabel="About asking AI for a match"
  info="Burrata’s own search goes first and always wins. If it finds nothing or takes long, the song’s details, neighbouring album tracks and the uploads found (titles, channels, lengths) go to your AI service. A wrong length, version or artist is still refused. The result can be wrong: it is marked “Matched by AI” and never used for downloads.">
  <input type="checkbox" class="setting-switch" role="switch" id="ai-matching-setting" checked={value.enabled && connected} disabled={!connected && !value.enabled} onchange={(event) => onchange({ ...value, enabled: event.currentTarget.checked })} />
</SettingRow>
{#if !connected}
  <p class="settings-group-hint">Needs an AI connection. <button type="button" class="link-button" onclick={onConnect}>Set it up in Connections</button></p>
{:else if value.enabled}
  <SettingRow indent label="Ask after" hint="Sooner finds slow songs earlier but sends more requests.">
    <SettingChoice id="ai-matching-ask-setting" label="Ask after" value={value.askAfterSeconds} options={aiMatchingAskOptions} onchange={(next) => onchange(withAskAfter(value, Number(next)))} />
  </SettingRow>
  <SettingRow indent label="Play its match after" hint="Or as soon as the normal search has given up.">
    <SettingChoice id="ai-matching-play-setting" label="Play its match after" value={value.playAfterSeconds} options={aiMatchingPlayOptions(value.askAfterSeconds)} onchange={(next) => onchange({ ...value, playAfterSeconds: Number(next) })} />
  </SettingRow>
{/if}
