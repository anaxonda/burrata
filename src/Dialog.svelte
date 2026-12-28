<script lang="ts">
  /**
   * The one modal dialog: centered on desktop, the PhoneSheet look (bottom sheet, `.phone-actions`) on a phone.
   * Built on `modalDialog`, so Escape and the Android Back gesture close the innermost layer. Content goes in the
   * body; `footer` holds the action buttons. `onClose` may veto (for example while a save is running).
   */
  import type { Snippet } from "svelte";
  import { modalDialog } from "./lib/modal-dialog";
  import { isPhone } from "./lib/phone.svelte";

  let { title, subtitle = "", label = "", eyebrow = "", onClose, size = "md", outside = false, closeLabel = "Close", closeDisabled = false, class: className = "", children, footer }: {
    title: string; subtitle?: string; /** aria-label when it should differ from the title */ label?: string; eyebrow?: string;
    onClose: () => void; size?: "sm" | "md" | "lg"; /** Close when the backdrop is clicked (not for forms with input). */ outside?: boolean;
    closeLabel?: string; closeDisabled?: boolean; class?: string; children: Snippet; footer?: Snippet;
  } = $props();
  const titleId = $props.id();
  const phone = $derived(isPhone());
</script>

<dialog class={`download-dialog app-dialog ${className}`} class:phone-actions={phone} class:phone-dialog={phone} data-size={size}
  aria-label={label || undefined} aria-labelledby={label ? undefined : titleId} tabindex="-1"
  use:modalDialog={{ onCancel: onClose, outside, noAutofocus: phone }}>
  <header>
    <div>{#if eyebrow}<p class="eyebrow">{eyebrow}</p>{/if}<h2 id={titleId}>{title}</h2>{#if subtitle}<p>{subtitle}</p>{/if}</div>
    <button type="button" class="app-dialog-close" aria-label={closeLabel} disabled={closeDisabled} onclick={onClose}>×</button>
  </header>
  <div class="app-dialog-body">{@render children()}</div>
  {#if footer}<footer class="app-dialog-footer">{@render footer()}</footer>{/if}
</dialog>

<style>
  .app-dialog[data-size="sm"] { width: min(400px, calc(100vw - 32px)); }
  .app-dialog[data-size="md"] { width: min(520px, calc(100vw - 32px)); }
  .app-dialog[data-size="lg"] { width: min(720px, calc(100vw - 32px)); }
  .app-dialog { max-height: calc(100dvh - 32px - var(--sai-top)); }
  .app-dialog::backdrop { background: color-mix(in srgb, #050806 76%, transparent); backdrop-filter: blur(5px); }
  .app-dialog header { display: flex; justify-content: space-between; }
  .app-dialog-footer { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; margin-top: 16px; }
  .app-dialog.phone-dialog { width: auto; }
  /* A question or a short list is as high as its content; the full-screen height belongs to the download windows. */
  .app-dialog.phone-dialog:is(.confirm-dialog, .album-source-dialog) { height: fit-content; }
  .app-dialog.phone-dialog .app-dialog-footer { display: grid; grid-auto-flow: row; }
</style>
