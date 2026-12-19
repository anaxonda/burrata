<script lang="ts">
  /** Small outline icons for the Settings home list (Feather-style strokes, same as the tab bar). */
  let { name, size = 22 }: { name: string; size?: number } = $props();
  const paths: Record<string, string> = {
    link: "M10 13a5 5 0 0 0 7.5.5l3-3a5 5 0 0 0-7-7l-1.7 1.7M14 11a5 5 0 0 0-7.5-.5l-3 3a5 5 0 0 0 7 7l1.7-1.7",
    sliders: "M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6",
    play: "M6 4l14 8-14 8z",
    library: "M4 19V5M9 19V5M14 19V8l6 11",
    download: "M12 3v12M7 10l5 5 5-5M4 21h16",
    plug: "M9 2v6M15 2v6M6 8h12v4a6 6 0 0 1-12 0zM12 18v4",
    wrench: "M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.2-.5-.5-2.2z",
  };
</script>
<svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d={paths[name] ?? paths.sliders} /></svg>
