<script lang="ts">
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  let { enabled = false, softNext = false, softTrackSelection = false, seconds = 5, onchange, onsoftnextchange, onsofttrackselectionchange, fadeOnPause = false, fadePauseSeconds = 3, onpausefadechange }: {
    enabled?: boolean;
    softNext?: boolean;
    softTrackSelection?: boolean;
    seconds?: number;
    onchange: (enabled: boolean, seconds: number) => void;
    onsoftnextchange?: (enabled: boolean) => void;
    onsofttrackselectionchange?: (enabled: boolean) => void;
    fadeOnPause?: boolean;
    fadePauseSeconds?: number;
    onpausefadechange?: (always: boolean, seconds: number) => void;
  } = $props();
  const lengthOptions = (seconds: number[]) => seconds.map(value => ({ value, label: `${value} ${value === 1 ? "second" : "seconds"}` }));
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
    <SettingChoice label="Crossfade duration" value={seconds} options={Array.from({length:12}, (_, i) => ({ value: i + 1, label: `${i + 1} ${i === 0 ? "second" : "seconds"}` }))} onchange={value => onchange(enabled, Number(value))} />
  </SettingRow>
{/if}
{#if onpausefadechange}
  <SettingRow label="Fade when pausing" info="Let the music fade away instead of stopping at once. Right-click or hold the play button to fade just once.">
    <input id="fade-on-pause-setting" class="setting-switch" role="switch" type="checkbox" checked={fadeOnPause} onchange={event => onpausefadechange?.(event.currentTarget.checked, fadePauseSeconds)} />
  </SettingRow>
  <SettingRow label="Pause fade length" indent>
    <SettingChoice label="Pause fade length" value={fadePauseSeconds} options={lengthOptions([1, 3, 5, 10])} onchange={value => onpausefadechange?.(fadeOnPause, Number(value))} />
  </SettingRow>
{/if}
