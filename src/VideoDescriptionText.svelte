<script lang="ts">
  let { text, clamped = false, onOverflow }: { text: string; clamped?: boolean; onOverflow?: (value: boolean) => void } = $props();

  function measure(node: HTMLElement) {
    if (!onOverflow) return;
    const check = () => { if (clamped) onOverflow?.(node.scrollHeight > node.clientHeight); };
    check();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(check);
    observer.observe(node);
    return { destroy: () => observer.disconnect() };
  }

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
</script>

<p class="video-description-text" class:clamped use:measure>{#each parts as part, index (index)}{@const href = index % 2 ? externalUrl(part) : undefined}{#if href}<a class:biography-link={!!onOverflow} {href} target="_blank" rel="noopener noreferrer">{part}</a>{:else}{part}{/if}{/each}</p>
