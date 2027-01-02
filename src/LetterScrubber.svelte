<script lang="ts">
  import { scrubberLetterAt } from "./lib/phone-list";

  let { letters, onJump }: { letters: string[]; onJump: (letter: string) => void } = $props();
  let active = $state<string>();
  let strip = $state<HTMLElement>();

  function move(event: PointerEvent) {
    if (!strip) return;
    const rect = strip.getBoundingClientRect();
    const letter = scrubberLetterAt(letters, (event.clientY - rect.top) / Math.max(1, rect.height));
    if (letter && letter !== active) { active = letter; onJump(letter); }
  }
  function start(event: PointerEvent) { strip?.setPointerCapture(event.pointerId); move(event); }
  function end() { active = undefined; }
</script>

<div class="letter-scrubber" role="group" aria-label="Jump to letter" bind:this={strip}
  onpointerdown={start} onpointermove={event => { if (active) move(event); }} onpointerup={end} onpointercancel={end}>
  {#each letters as letter (letter)}<button type="button" tabindex="-1" aria-label={`Jump to ${letter}`} data-active={active === letter ? "" : undefined} onclick={() => onJump(letter)}>{letter}</button>{/each}
  {#if active}<div class="letter-bubble" aria-hidden="true">{active}</div>{/if}
</div>

<style>
  .letter-scrubber { position: fixed; z-index: 20; right: 2px; top: 22%; bottom: calc(var(--phone-tabs-height, 56px) + var(--phone-mini-height, 56px) + 12px); width: 22px; display: flex; flex-direction: column; justify-content: space-between; align-items: center; touch-action: none; user-select: none; }
  button { all: unset; flex: 1 1 0; min-height: 0; display: grid; place-items: center; width: 100%; font-size: 10px; font-weight: 700; line-height: 1; color: var(--accent); }
  button[data-active] { color: var(--text); }
  .letter-bubble { position: absolute; right: 36px; top: 50%; transform: translateY(-50%); display: grid; place-items: center; width: 56px; height: 56px; border-radius: var(--preset-corner, 12px); background: var(--raised, #2a2f35); color: var(--text); font-size: 28px; font-weight: 700; box-shadow: 0 6px 20px #0006; pointer-events: none; }
</style>
