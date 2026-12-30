<script lang="ts">
  import { tick } from "svelte";
  import type { Adjustment } from "./lib/timing-menu";

  let { adjustment, speaker = false, disabled = false, action, onReset }: {
    action?: import("svelte").Snippet;
    adjustment: Adjustment;
    speaker?: boolean;
    disabled?: boolean;
    /** Speaker reset also clears a measurement, even at zero fine adjustment. */
    onReset?: () => void;
  } = $props();

  const limit = $derived(speaker ? 2 : 30);
  const value = $derived(adjustment.seconds);
  const label = $derived(speaker ? "Fine adjustment" : "Lyrics timing");
  const formatted = $derived((value > 0 ? "+" : value < 0 ? "−" : "") +
    Math.abs(value).toFixed(speaker ? (Math.round(value * 1000) % 10 ? 3 : 2) : 1) + " s");
  let editingTarget = $state<string | null>(null);
  $effect.pre(() => {
    if (editingTarget !== null && editingTarget !== adjustment.target) editingTarget = null;
  });
  let field = $state<HTMLInputElement>();
  let trigger = $state<HTMLButtonElement>();
  let limited = $state(false);

  function apply(seconds: number) {
    limited = Math.abs(seconds) > limit;
    adjustment.setSeconds(Math.max(-limit, Math.min(limit, seconds)));
  }
  function finish(cancel = false) {
    if (editingTarget !== adjustment.target) return;
    editingTarget = null;
    if (cancel || !field) return;
    const match = /^([+-]?(?:\d+(?:\.\d*)?|\.\d+))\s*(ms|s)?$/i.exec(field.value.trim().replace(",", ".").replace("−", "-"));
    if (match) apply(Number(match[1]) / (match[2]?.toLowerCase() === "ms" ? 1000 : 1));
  }
  function key(event: KeyboardEvent) {
    if (event.isComposing || !["Enter", "Escape"].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    finish(event.key === "Escape");
    void tick().then(() => trigger?.focus());
  }
</script>

<div class="timing-adjust" role="group" aria-label={label}>
  <div class="timing-stepper">
    {#each (speaker ? [-0.1, -0.01, 0, 0.01, 0.1] : [-1, -0.1, 0, 0.1, 1]) as step}
      {#if step === 0}
        {#if editingTarget !== null}
          <input bind:this={field} aria-label={label + " in seconds or ms"} value={value}
            onkeydown={key} onblur={() => finish()} />
        {:else}
          <button type="button" class="timing-value" bind:this={trigger} {disabled}
            aria-label={`Edit ${label.toLowerCase()}, ${formatted}`}
            onclick={async () => { limited = false; editingTarget = adjustment.target; await tick(); field?.focus(); field?.select(); }}>
            <span>{formatted}</span>
          </button>
        {/if}
      {:else}
        {@const amount = Math.abs(step)}
        <button type="button" aria-label={`Shift ${speaker ? "visuals" : "lyrics"} ${step > 0 ? "later" : "earlier"} by ${amount} ${amount === 1 ? "second" : "seconds"}`}
          disabled={disabled || (step > 0 ? value >= limit : value <= -limit)}
          onclick={() => apply(Math.round((value + step) * 1000) / 1000)}>{step > 0 ? "+" : "−"}{amount}</button>
      {/if}
    {/each}
  </div>
  <small role="status" class:quiet={!limited}>{limited ? "Limited to " + formatted + "." : formatted}</small>
  <div class="adjust-line" class:speaker>
    {#if speaker}Fine adjustment{:else}{@render action?.()}{/if}
  {#if value !== 0 || onReset}
    <button class="timing-reset" type="button" {disabled} onclick={() => {
      limited = false;
      if (onReset) onReset(); else adjustment.setSeconds(0);
    }}>Reset</button>
  {/if}
  </div>
</div>

<style>
  .timing-stepper { display:grid; grid-template-columns:repeat(2,minmax(44px,1fr)) minmax(60px,1.55fr) repeat(2,minmax(44px,1fr)); gap:2px }
  .timing-stepper :is(button,input) { width:100%; min-width:0; box-sizing:border-box; padding:0; font-size:13px; font-variant-numeric:tabular-nums; white-space:nowrap; justify-content:center; text-align:center }
  .timing-adjust :is(button,input) { min-height:44px }
  .timing-adjust { display:flex; flex-direction:column; gap:6px }
  .adjust-line { display:flex; align-items:center; justify-content:space-between; min-height:44px }
  .speaker { order:-1; min-height:30px }
  .timing-adjust .timing-reset { width:auto !important; min-height:30px !important; margin:0 !important; background:none; color:var(--accent); border:none; padding:0 4px; font-size:13px }
  .quiet { position:absolute; width:1px; height:1px; overflow:hidden; clip-path:inset(50%) }
</style>
