<script lang="ts">
  import { cleanErrorText } from "./lib/not-shared";
  /** The one page-level error: an inline message box with an optional Retry. Transient errors use the toast above the player bar instead. */
  let { message, detail = "", onRetry, retryLabel = "Retry", class: className = "" }: {
    message: string; detail?: string; onRetry?: () => void; retryLabel?: string; class?: string;
  } = $props();
</script>

<div class={`page-error ${className}`.trim()} role="alert">
  <svg class="page-error-icon" viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><circle cx="12" cy="12" r="9" /><path d="M12 7.5v5.5M12 16.5h.01" /></svg>
  <div class="page-error-text"><span class="page-error-message">{cleanErrorText(message)}</span>{#if detail}<span class="page-error-detail">{cleanErrorText(detail)}</span>{/if}</div>
  {#if onRetry}<button type="button" class="page-error-retry" onclick={onRetry}>{retryLabel}</button>{/if}
</div>

<style>
  .page-error { display: flex; align-items: center; gap: 10px; margin: 12px 16px; padding: 10px 12px; border: 1px solid color-mix(in srgb, var(--danger) 40%, var(--line)); border-radius: var(--preset-corner, 10px); background: color-mix(in srgb, var(--danger) 9%, var(--surface)); color: var(--text); font-size: 13px; line-height: 1.45; box-sizing: border-box; }
  .page-error-icon { flex: none; color: var(--danger); }
  .page-error-text { flex: 1 1 auto; min-width: 0; display: grid; gap: 2px; overflow-wrap: anywhere; }
  .page-error-detail { color: var(--muted); font-size: 12px; }
  .page-error-retry { flex: none; }
</style>
