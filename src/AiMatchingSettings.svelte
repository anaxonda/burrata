<script lang="ts">
  // "Use AI to help find songs": off by default; uses the AI connection of Services & API keys.
  import SecondsChoice from "./SecondsChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { aiMatchingLimit, askChoice, askOptions, defaultAiMatching, playChoice, playOptions, withAsk, withinLimit, withPlay, type Correction } from "./lib/ai-matching";
  import type { AiMatching, AiMatchingAsk } from "./lib/types";

  let { value: saved = defaultAiMatching, startTimeoutSeconds = 30, issue = "", connected, onchange, onConnect }: {
    value?: AiMatching;
    startTimeoutSeconds?: number;
    /** An AI connection with a key exists. */
    connected: boolean;
    issue?: string;
    onchange: (value: AiMatching) => void;
    onConnect: () => void;
  } = $props();
  const limit = $derived(aiMatchingLimit(startTimeoutSeconds));
  const value = $derived(withinLimit(saved, limit));
  /** Only the second time is ever moved, so the note stands there. */
  let playNote = $state("");
  function changed({ value, note }: Correction) {
    playNote = note;
    onchange(value);
  }
</script>

<SettingRow label="Use AI to help find songs" hint={`${issue ? issue + " " : ""}Sending song details and search results to your AI service may cost money. Results can include Bandcamp and music server titles, upload descriptions, and Soulseek file and album folder names.`} infoLabel="About asking AI for a match"
  info="Burrata’s own search always runs and wins. During native playback, Burrata can ask once about the next song in the last 30 seconds if there’s no clear match. If nothing fits or matching takes too long, the song’s details, neighbouring album tracks and the uploads found (titles, channels, lengths) go to your AI service. A match Burrata can confirm plays at once. Other playback matches are marked “Matched by AI” and can be wrong. Automatic Soulseek downloads may use an AI suggestion when no file matches. Another length, or a title that says live, cover or remix, is refused.">
  <input type="checkbox" class="setting-switch" role="switch" id="ai-matching-setting" checked={value.enabled && connected} disabled={!connected && !value.enabled} onchange={(event) => onchange({ ...value, enabled: event.currentTarget.checked })} />
</SettingRow>
{#if !connected}
  <p class="settings-group-hint">Needs an AI connection. <button type="button" class="link-button" onclick={onConnect}>Set it up in Connections</button></p>
{:else if value.enabled}
  <SettingRow indent wrap={false} label="Start AI matching" hint="Counted from pressing play. Sooner if the normal search has found nothing.">
    <SecondsChoice id="ai-matching-ask-setting" label="Start AI matching" choice={askChoice(value, limit)} seconds={value.askAfterSeconds} options={askOptions(value, limit)} {limit}
      onchoose={(next) => changed(/^\d+$/.test(next) ? withAsk(value, "afterSeconds", Number(next)) : withAsk(value, next as AiMatchingAsk))} onseconds={(next) => changed(withAsk(value, "afterSeconds", next))} />
  </SettingRow>
  <SettingRow indent wrap={false} label="Play an unconfirmed AI match" hint="At the latest. Sooner if the normal search has found nothing. A confirmed match plays at once.">
    <SecondsChoice id="ai-matching-play-setting" label="Play an unconfirmed AI match" choice={playChoice(value, limit)} seconds={value.playAfterSeconds} options={playOptions(value, limit)} {limit} note={playNote}
      onchoose={(next) => changed(withPlay(value, Number(next)))} onseconds={(next) => changed(withPlay(value, next))} />
  </SettingRow>
{/if}
