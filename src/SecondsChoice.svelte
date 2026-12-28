<script lang="ts">
  // A choice of times with "Custom…", which opens a number field for whole seconds.
  import { tick } from "svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import { typedSeconds } from "./lib/ai-matching";

  let { id, label, choice, seconds, options, limit, note = "", onchoose, onseconds }: {
    id: string; label: string;
    /** The current option; "custom" for a time that is not listed. */
    choice: string;
    seconds: number;
    options: readonly { value: string; label: string }[];
    limit: number;
    /** Why another value than the chosen one is used. */
    note?: string;
    onchoose: (value: string) => void;
    onseconds: (seconds: number) => void;
  } = $props();
  let editing = $state(false);
  let problem = $state("");
  let input = $state<HTMLInputElement>();
  const open = $derived(editing || choice === "custom");

  async function choose(value: string) {
    problem = "";
    editing = value === "custom";
    if (!editing) return onchoose(value);
    await tick();
    input?.focus();
    input?.select();
  }
  function use() {
    if (!input) return;
    const typed = typedSeconds(input.value, limit);
    if (!typed) {
      input.value = String(seconds);
      problem = `Enter 1 to ${limit} seconds. Still ${seconds}.`;
      return;
    }
    problem = typed.corrected ? `Changed to ${typed.seconds}: only whole seconds from 1 to ${limit} can take effect.` : "";
    input.value = String(typed.seconds);
    if (typed.seconds !== seconds || choice !== "custom") onseconds(typed.seconds);
  }
</script>
<span class="seconds-choice">
  <SettingChoice {id} {label} value={open ? "custom" : choice} {options} onchange={(value) => void choose(value)} />
  {#if open}
    <label class="seconds"><input bind:this={input} type="number" inputmode="numeric" min="1" max={limit} step="1" value={seconds} aria-label={`${label}, seconds`} aria-describedby={`${id}-range`} onchange={use} onkeydown={(event) => { if (event.key === "Enter") { event.preventDefault(); use(); } }} /> <small id={`${id}-range`}>1 to {limit} seconds</small></label>
  {/if}
  {#if problem || note}<small class="seconds-note" role="status">{problem || note}</small>{/if}
</span>
<style>
  .seconds-choice { display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-width: 100%; }
  /* The longest choices show in full: a wider column on desktop, a second line where that is not enough. */
  :global(.app-shell:not(.phone) .setting-row .setting-row-control:has(> .seconds-choice)) { max-width: min(330px, 60%); }
  .seconds-choice :global(.setting-choice) { white-space: normal; text-align: start; }
  .seconds { display: flex; align-items: center; gap: 8px; margin: 0; }
  .seconds input { width: 5.5rem; }
  small { color: var(--muted); }
  .seconds-note { max-width: 22rem; text-align: right; overflow-wrap: anywhere; }
</style>
