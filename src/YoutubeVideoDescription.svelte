<script lang="ts">
  import { tick } from "svelte";

  let { title, text }: { title: string; text: string } = $props();
  const id = $props.id();
  let button: HTMLButtonElement;
  let panel = $state<HTMLDivElement>();
  let open = $state(false);

  // Render provider text literally. Only absolute HTTP(S) URLs become links.
  const parts = $derived(text.split(/(https?:\/\/[^\s<>"']+)/iu));

  function externalUrl(value: string): string | undefined {
    if (!/^https?:\/\//i.test(value)) return undefined;
    try {
      const url = new URL(value);
      return url.host && !url.username && !url.password ? url.href : undefined;
    } catch {
      return undefined;
    }
  }

  async function toggle() {
    if (open) {
      close(true);
      return;
    }
    open = true;
    await tick();
    if (!open || !panel?.isConnected) return;
    if (typeof panel.showPopover === "function") {
      panel.setAttribute("popover", "manual");
      try { panel.showPopover(); } catch { panel.removeAttribute("popover"); }
    }
    const anchor = button.getBoundingClientRect();
    const width = panel.offsetWidth;
    const height = panel.offsetHeight;
    panel.style.left = `${Math.max(8, Math.min(anchor.right - width, window.innerWidth - width - 8))}px`;
    panel.style.top = `${anchor.bottom + height + 6 <= window.innerHeight - 8
      ? anchor.bottom + 6
      : Math.max(8, anchor.top - height - 6)}px`;
    panel.focus({ preventScroll: true });
  }

  function close(restoreFocus = false) {
    if (!open) return;
    open = false;
    if (panel?.hasAttribute("popover")) panel.hidePopover();
    if (restoreFocus) button?.focus({ preventScroll: true });
  }

  $effect(() => {
    if (!open) return;
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !panel?.contains(event.target) && !button?.contains(event.target)) close();
    }
    function escape(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      close(true);
    }

    function closeOnResize() { close(true); }
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    window.addEventListener("resize", closeOnResize);
    return () => {
      window.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("keydown", escape, true);
      window.removeEventListener("resize", closeOnResize);
    };
  });
</script>

<button bind:this={button} class="video-description-toggle" type="button" title="Video description"
  aria-label={`Video description for ${title}`} aria-haspopup="dialog" aria-expanded={open}
  aria-controls={open ? id : undefined} onclick={toggle}><span aria-hidden="true">ⓘ</span></button>
{#if open}
  <div bind:this={panel} {id} class="video-description-popover" role="dialog"
    aria-label={`Video description for ${title}`} tabindex="-1">
    <p>{#each parts as part, index (index)}{@const href = index % 2 ? externalUrl(part) : undefined}{#if href}<a {href} target="_blank" rel="noopener noreferrer">{part}</a>{:else}{part}{/if}{/each}</p>
  </div>
{/if}

<style>
  .video-description-toggle {
    display: grid; place-items: center; width: 28px; height: 28px; padding: 0;
    border: 0; border-radius: 4px; background: transparent; color: var(--muted);
    font-size: 17px; cursor: pointer;
  }
  .video-description-toggle:hover, .video-description-toggle[aria-expanded="true"] { color: var(--accent); }
  .video-description-popover {
    position: fixed; z-index: 100; inset: auto; margin: 0; box-sizing: border-box;
    width: min(28rem, calc(100vw - 16px)); max-height: 40vh; overflow: auto; overscroll-behavior: contain;
    padding: 0.75rem; border: 1px solid var(--line); border-radius: 8px;
    background: var(--raised, #222); color: var(--text, #eee); box-shadow: 0 8px 24px #0006;
  }
  p { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
  a { color: var(--accent); text-decoration: underline; }
</style>
