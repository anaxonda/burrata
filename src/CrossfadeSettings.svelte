<script lang="ts">
  import SettingRow from "./SettingRow.svelte";
  let { enabled = false, softNext = false, softTrackSelection = false, seconds = 5, onchange, onsoftnextchange, onsofttrackselectionchange }: {
    enabled?: boolean;
    softNext?: boolean;
    softTrackSelection?: boolean;
    seconds?: number;
    onchange: (enabled: boolean, seconds: number) => void;
    onsoftnextchange?: (enabled: boolean) => void;
    onsofttrackselectionchange?: (enabled: boolean) => void;
  } = $props();
</script>
<SettingRow label="Crossfade songs" info="Blend songs during natural transitions, including albums. Changes apply to the next transition.">
  <input id="crossfade-settings" class="setting-switch" role="switch" type="checkbox" checked={enabled} onchange={event => onchange(event.currentTarget.checked, seconds)} />
</SettingRow>
{#if onsoftnextchange}
  <SettingRow label="Fade when skipping" infoLabel="About Soft Next" info="Fade out when you skip to the next queued track. The current track keeps playing while the next one loads.">
    <input id="soft-next-setting" class="setting-switch" role="switch" type="checkbox" checked={softNext} onchange={event => onsoftnextchange?.(event.currentTarget.checked)} />
  </SettingRow>
{/if}
{#if onsofttrackselectionchange}
  <SettingRow label="Fade when picking a song" info="Fade into a song you choose from a list instead of cutting to it.">
    <input id="soft-track-selection-setting" class="setting-switch" role="switch" type="checkbox" checked={softTrackSelection} onchange={event => onsofttrackselectionchange?.(event.currentTarget.checked)} />
  </SettingRow>
{/if}
{#if enabled || softNext || softTrackSelection}
  <SettingRow label="Fade length" indent>
    <select aria-label="Crossfade duration" value={seconds} onchange={event => onchange(enabled, Number(event.currentTarget.value))}>{#each Array.from({length:12}, (_, i) => i + 1) as n}<option value={n}>{n} {n === 1 ? "second" : "seconds"}</option>{/each}</select>
  </SettingRow>
{/if}
