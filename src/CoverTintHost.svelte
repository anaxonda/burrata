<script lang="ts">
  /**
   * Headless: sets the cover-tint custom properties on the app shell in one place (all chrome reads them from CSS, no per-component colour logic).
   * The palette is the one already cached for the cover (one 24x24 sample per artwork URL); the cross-fade is CSS only.
   */
  import { onMount } from "svelte";
  import { loadCoverPalette } from "./lib/cover-palette";
  import { coverTint, coverTintActive, crossfadeMidpointContrast, type CoverTint, type CoverTintMode } from "./lib/cover-tint";
  import { reducedMotionPref } from "./lib/reduced-motion.svelte";

  let { url, mode, fullscreen, light }: { url: string | null | undefined; mode: CoverTintMode; fullscreen: boolean; light: boolean } = $props();
  let host = $state<HTMLElement>();
  let tint = $state<CoverTint | null>(null);
  const active = $derived(coverTintActive(mode, fullscreen));

  $effect(() => {
    const u = url, wanted = active, theme = light ? "light" : "dark";
    if (!wanted || !u) { tint = null; return; }
    let current = true;
    void loadCoverPalette(u).then(p => { if (current) tint = coverTint(p, theme); });
    return () => { current = false; };
  });

  let wasTinted = false, shown: CoverTint | null = null;
  $effect(() => {
    const shell = host?.closest<HTMLElement>(".app-shell");
    if (!shell) return;
    const t = tint;
    if (!t) { for (const name of ["accent", "accent-ink", "glass", "raised", "fade"]) shell.style.removeProperty(`--cover-${name}`); shell.classList.remove("cover-tint"); wasTinted = false; shown = null; return; }
    // First colours appear at once; later changes (next track) fade, unless motion is reduced.
    // A fade whose midpoint would drop under 4.5:1 is skipped (the colours switch at once).
    const fadeOk = wasTinted && shown && crossfadeMidpointContrast(shown, t) >= 4.5;
    const fade = fadeOk && !reducedMotionPref.value ? "1s" : "0s";
    shown = t;
    const apply = (fadeValue = fade) => {
      shell.style.setProperty("--cover-fade", fadeValue);
      shell.style.setProperty("--cover-accent", t.accent);
      shell.style.setProperty("--cover-accent-ink", t.accentInk);
      shell.style.setProperty("--cover-glass", t.glass);
      shell.style.setProperty("--cover-raised", t.raised);
      shell.classList.add("cover-tint");
    };
    apply();
    wasTinted = true;
    // The shell's own style/class attributes are rewritten by the app (player height, np-open ...), which drops these custom properties
    // and left the chrome on the dark default glass (a grey slab over the light theme): put them back whenever one goes missing.
    const observer = typeof MutationObserver === "function" ? new MutationObserver(() => {
      if (shell.style.getPropertyValue("--cover-glass") !== t.glass || shell.style.getPropertyValue("--cover-accent") !== t.accent || !shell.classList.contains("cover-tint")) apply("0s");
    }) : null;
    observer?.observe(shell, { attributes: true, attributeFilter: ["style", "class"] });
    return () => observer?.disconnect();
  });
  onMount(() => () => { const shell = host?.closest<HTMLElement>(".app-shell"); shell?.classList.remove("cover-tint"); });
</script>
<span bind:this={host} hidden aria-hidden="true"></span>
