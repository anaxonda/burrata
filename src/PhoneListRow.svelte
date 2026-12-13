<script lang="ts">
  import type { Snippet } from "svelte";

  let { title, subtitle = "", round = false, active = false, offline = "", device = "", art, trailing, onclick, oncontextmenu, label, class: className = "" }: {
    title: string;
    /** One secondary line, ellipsised. */
    subtitle?: string;
    /** Round artwork (artists); square otherwise. */
    round?: boolean;
    active?: boolean;
    /** Tooltip/label for the tiny available-offline icon; the icon renders only when set. */
    offline?: string;
    /** Name of the device that holds the item; the "on <device>" icon renders only when the item has a `device` field. */
    device?: string;
    art?: Snippet;
    /** Trailing control (a 44px menu button); rendered outside the main button. */
    trailing?: Snippet;
    onclick?: (event: MouseEvent) => void;
    oncontextmenu?: (event: MouseEvent) => void;
    label?: string;
    class?: string;
  } = $props();
</script>

<div class={`phone-row ${className}`} class:active>
  <button type="button" class="phone-row-main" aria-label={label} aria-current={active ? "true" : undefined} {onclick} {oncontextmenu}>
    <span class="phone-row-art" class:round aria-hidden="true">{@render art?.()}</span>
    <span class="phone-row-copy">
      <strong class="phone-row-title">{title}</strong>
      <span class="phone-row-sub">
        {#if offline}<span class="phone-row-icon" role="img" aria-label={offline} title={offline}>⇩</span>{/if}
        {#if device}<span class="phone-row-icon" role="img" aria-label={`On ${device}`} title={`On ${device}`}>▯</span>{/if}
        {#if subtitle}<span class="phone-row-subtext">{subtitle}</span>{/if}
      </span>
    </span>
  </button>
  {@render trailing?.()}
</div>

<style>
  .phone-row { position: relative; display: flex; align-items: center; min-width: 0; min-height: 60px; box-sizing: border-box; padding: 6px 0 6px 0; }
  .phone-row::after { content: ""; position: absolute; left: 60px; right: 0; bottom: 0; height: 1px; background: color-mix(in srgb, var(--line, #454a50) 45%, transparent); }
  .phone-row-main { all: unset; box-sizing: border-box; display: flex; align-items: center; gap: 12px; flex: 1 1 0; min-width: 0; min-height: 48px; cursor: pointer; }
  .phone-row-main:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .phone-row.active .phone-row-title { color: var(--accent); }
  .phone-row-art { display: grid; flex: none; width: 48px; height: 48px; overflow: hidden; border-radius: 6px; background: var(--raised, #22262b); place-items: center; }
  .phone-row-art.round { border-radius: 50%; }
  .phone-row-art :global(img) { width: 100%; height: 100%; object-fit: cover; }
  .phone-row-copy { display: grid; gap: 1px; flex: 1 1 0; min-width: 0; }
  .phone-row-title, .phone-row-subtext { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .phone-row-title { font-size: 15px; font-weight: 600; }
  .phone-row-sub { display: flex; align-items: center; gap: 5px; min-width: 0; font-size: 13px; color: var(--muted); }
  .phone-row-subtext { flex: 0 1 auto; }
  .phone-row-icon { flex: none; font-size: 11px; color: var(--accent); }
  .phone-row :global(.phone-row-menu) { flex: none; width: 44px; height: 44px; padding: 0; border: 0; background: transparent; color: var(--muted); font-size: 20px; }
</style>
