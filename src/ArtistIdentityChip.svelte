<script lang="ts">
  import MenuIcon from "./MenuIcon.svelte";
  import { dismissDetails } from "./lib/dismiss";

  let { label, href, action, onAction, onClear, disabled = false }: {
    label: string;
    href?: string;
    action?: string;
    onAction?: () => void;
    onClear?: () => void;
    disabled?: boolean;
  } = $props();
</script>

<span class="chip">
  {#if href}<a {href} target="_blank" rel="noreferrer">{label} ↗︎</a>{:else}<span>{label}</span>{/if}
  {#if action || onClear}
    <details use:dismissDetails>
      <summary aria-label={`Actions for ${label}`}><MenuIcon name="more" /></summary>
      <div>
        {#if action}<button type="button" {disabled} onclick={onAction}>{action}</button>{/if}
        {#if onClear}<button type="button" {disabled} onclick={onClear}>Restore automatic matching</button>{/if}
      </div>
    </details>
  {/if}
</span>

<style>
  .chip { display: inline-flex; align-items: center; gap: .35rem; border: 1px solid var(--border); border-radius: var(--preset-corner, .5rem); padding: .25rem .45rem; }
  a { color: inherit; }
  details { position: relative; }
  summary { cursor: pointer; list-style: none; padding-inline: .15rem; }
  summary::-webkit-details-marker { display: none; }
  details div { position: absolute; z-index: 8; inset-inline-start: 0; display: grid; min-width: max-content; padding: .25rem; background: var(--surface, #202328); border: 1px solid var(--border); border-radius: var(--preset-corner, .4rem); }
  button { text-align: start; }
</style>
