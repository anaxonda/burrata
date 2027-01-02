<script lang="ts">
  import type { MenuIconName } from "./lib/menu-icon";
  let { name, size = 20 }: { name: MenuIconName; size?: number | string } = $props();
</script>

<svg aria-hidden="true" focusable="false" class="menu-icon" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
  {#if name === "bookmark"}
    <path d="M6 4h12v17l-6-4-6 4Z" />
  {:else if name === "plus"}
    <path d="M12 5v14M5 12h14" />
  {:else if name === "heart"}
    <path d="M20.8 8.7c0 5-8.8 10-8.8 10s-8.8-5-8.8-10a4.5 4.5 0 0 1 8.8-1.2 4.5 4.5 0 0 1 8.8 1.2Z" />
  {:else if name === "queue"}
    <path d="M4 6h16M4 11h16M4 16h10" /><path d="m17 15 4 3-4 3z" />
  {:else if name === "play"}
    <path d="m8 5 11 7-11 7z" />
  {:else if name === "radio"}
    <circle cx="12" cy="12" r="2" /><path d="M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 4.9a10 10 0 0 0 0 14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
  {:else if name === "external"}
    <path d="M14 4h6v6M20 4l-9 9" /><path d="M18 13v6a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h6" />
  {:else if name === "download"}
    <path d="M12 3v12m-5-5 5 5 5-5" /><path d="M5 17v3h14v-3" />
  {:else if name === "info"}
    <circle cx="12" cy="12" r="9" /><path d="M12 11v5m0-8h.01" />
  {:else if name === "window"}
    <rect x="4" y="5" width="16" height="14" rx="2" /><path d="M4 9h16M8 7h.01M11 7h.01" />
  {:else if name === "search"}
    <circle cx="10.8" cy="10.8" r="6.8" /><path d="m16 16 4 4" />
  {:else if name === "select"}
    <rect x="4" y="4" width="16" height="16" rx="2" /><path d="m8 12 2.5 2.5L16 9" />
  {:else if name === "remove"}
    <circle cx="12" cy="12" r="9" /><path d="M8 12h8" />
  {:else if name === "edit"}
    <path d="m4 16.5-.8 4.3 4.3-.8L19 8.5 15.5 5z" /><path d="m13.8 6.7 3.5 3.5" />
  {:else if name === "refresh"}
    <path d="M20 7v5h-5" /><path d="M19 12a7 7 0 1 0 1.1 4" />
  {:else if name === "copy"}
    <rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" />
  {:else if name === "export"}
    <path d="M12 15V3m-5 5 5-5 5 5" /><path d="M5 13v7h14v-7" />
  {:else if name === "arrow-up"}
    <path d="m6 14 6-6 6 6" />
  {:else if name === "arrow-down"}
    <path d="m6 10 6 6 6-6" />
  {:else if name === "album"}
    <rect x="4" y="4" width="16" height="16" rx="2" /><circle cx="12" cy="12" r="4" /><circle cx="12" cy="12" r=".7" />
  {:else if name === "folder-open"}
    <path d="M3 17V6a1 1 0 0 1 1-1h6l2 2h6a2 2 0 0 1 2 2" />
    <path d="M3 18.5 5.5 11h16l-2.7 8H4a1 1 0 0 1-1-.5Z" />
  {:else if name === "next"}
    <path d="m5 5 9 7-9 7z" /><path d="M18 5v14" />
  {:else if name === "shuffle"}
    <path d="M4 7h3c5 0 5 10 10 10h3M4 17h3c1.6 0 2.7-.9 3.6-2.1M13.4 9.1C14.3 7.9 15.4 7 17 7h3" /><path d="m18 4 3 3-3 3M18 14l3 3-3 3" />
  {:else if name === "user"}
    <circle cx="12" cy="8" r="4" /><path d="M4 21c0-4.4 3.6-7 8-7s8 2.6 8 7" />
  {:else if name === "note"}
    <path d="M5 4h14v12l-5 5H5z" /><path d="M14 21v-5h5M8 9h8M8 13h4" />
  {:else if name === "share"}
    <circle cx="6" cy="12" r="2.5" /><circle cx="18" cy="6" r="2.5" /><circle cx="18" cy="18" r="2.5" /><path d="m8.2 10.8 7.6-3.6M8.2 13.2l7.6 3.6" />
  {:else if name === "video"}
    <rect x="3" y="6" width="18" height="12" rx="3" /><path d="m10 9.5 5 2.5-5 2.5z" />
  {:else if name === "trash"}
    <path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v6M14 11v6" />
  {:else if name === "playlist-add"}
    <path d="M4 6h12M4 11h12M4 16h7" /><path d="M18 14v6M15 17h6" />
  {:else if name === "device"}
    <rect x="7" y="3" width="10" height="18" rx="2" /><path d="M12 8v6m-2.5-2.5L12 14l2.5-2.5M11 18h2" />
  {:else if name === "retry"}
    <path d="M4 12a8 8 0 1 0 2.5-5.8" /><path d="M4 4v4h4" />
  {:else if name === "list-check"}
    <path d="M4 6h9M4 12h9M4 18h6" /><path d="m15 15 2.5 2.5L21 13" />
  {:else if name === "invert"}
    <rect x="4" y="4" width="16" height="16" rx="2" /><path d="M12 4v16" /><path d="M12 4h6a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2h-6z" fill="currentColor" />
  {:else if name === "more"}
    <circle cx="5" cy="12" r="1.3" fill="currentColor" /><circle cx="12" cy="12" r="1.3" fill="currentColor" /><circle cx="19" cy="12" r="1.3" fill="currentColor" />
  {:else if name === "chevron-up"}<path d="m6 15 6-6 6 6" />
  {:else if name === "chevron-down"}<path d="m6 9 6 6 6-6" />
  {:else if name === "music"}<path d="M9 18V6l10-2v12" /><circle cx="7" cy="18" r="2" /><circle cx="17" cy="16" r="2" />
  {:else if name === "list"}<path d="M4 6h16M4 12h16M4 18h10" />
  {:else if name === "history"}<circle cx="12" cy="12" r="8.5" /><path d="M12 7.5V12l3 2" />
  {:else if name === "heart-fill"}
    <path d="M20.8 8.7c0 5-8.8 10-8.8 10s-8.8-5-8.8-10a4.5 4.5 0 0 1 8.8-1.2 4.5 4.5 0 0 1 8.8 1.2Z" fill="currentColor" />
  {:else if name === "repeat"}<path d="M4 12a8 8 0 1 0 2.5-5.8" /><path d="M4 4v4h4" />
  {:else if name === "wave"}<path d="M3 13c2-5 4-5 6 0s4 5 6 0 4-5 6 0" />
  {:else if name === "expand"}<path d="M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7" />
  {:else if name === "infinity"}<path d="M12 12c-2-2.7-3.500-4-5.500-4a4 4 0 0 0 0 8c2 0 3.500-1.300 5.500-4s3.500-4 5.500-4a4 4 0 0 1 0 8c-2 0-3.500-1.300-5.500-4Z" />
  {:else if name === "place"}
    <path d="M19 10c0 5-7 11-7 11s-7-6-7-11a7 7 0 0 1 14 0Z" /><circle cx="12" cy="10" r="2.5" />
  {:else if name === "check"}<path d="m5 12.5 4.5 4.5L19 7.5" />
  {:else if name === "warning"}
    <path d="M12 4 2.5 20h19Z" /><path d="M12 10v4.5m0 3h.01" />
  {:else if name === "close"}
    <path d="M6 6l12 12M18 6 6 18" />
  {:else if name === "reset"}
    <path d="M12 5a7 7 0 1 1-6.7 5" /><path d="M5 4v6h6" />
  {:else if name === "undo"}
    <path d="M9 7 4 12l5 5" /><path d="M4 12h10a6 6 0 0 1 0 12" transform="translate(0 -4)" />
  {:else if name === "reveal"}
    <path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /><circle cx="12" cy="13" r="2.5" />
  {:else if name === "swap"}
    <path d="M4 8h14m-4-4 4 4-4 4M20 16H6m4-4-4 4 4 4" />
  {:else if name === "folder"}
    <path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
  {/if}
</svg>
