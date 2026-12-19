<script lang="ts">
  /** Line icon for a navigation id: the library sections (lib/nav-sections.ts) and the fixed tabs. */
  let { id, size = 24 }: { id: string; size?: number } = $props();
</script>

<svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
  {#if id === "playlists"}<path d="M4 6h12M4 11h12M4 16h7" /><path d="M18 14.5v5" /><circle cx="16" cy="19.5" r="2" />
        {:else if id === "search"}<circle cx="11" cy="11" r="6.5" /><path d="m16 16 4.5 4.5" />
        {:else if id === "library"}<path d="M5 4v16M10 4v16" /><path d="m14.5 5.5 4.6-1.2 2 15.4-4.6 1.2z" />
        {:else if id === "radio"}<circle cx="12" cy="12" r="2" /><path d="M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 4.9a10 10 0 0 0 0 14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
        {:else if id === "queue"}<path d="M4 6h12M4 11h12M4 16h6" /><path d="m15 14 5 3-5 3z" />
        {:else if id === "history"}<circle cx="12" cy="12" r="8" /><path d="M12 7.5V12l3 2" />
        {:else if id === "downloaded"}<path d="M12 4v11M7.5 10.5 12 15l4.5-4.5M5 20h14" />
        {:else if id === "folders"}<path d="M3.5 7a1.5 1.5 0 0 1 1.5-1.5h4l2 2.5h8A1.5 1.5 0 0 1 20.5 9.5V17a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 17z" />
        {:else if id === "notes"}<path d="M5 20h4L19.5 9.5a2.1 2.1 0 0 0-3-3L6 17z" />
        {:else if id === "artists"}<circle cx="12" cy="8.5" r="3.5" /><path d="M5 20c.8-3.6 3.5-5.5 7-5.5s6.2 1.9 7 5.5" />
        {:else if id === "albums"}<rect x="4" y="4" width="16" height="16" rx="2" /><circle cx="12" cy="12" r="3.5" />
        {:else if id === "works"}<path d="M6 19.5 12 4l6 15.5" /><path d="M8.2 14h7.6" />
        {:else if id === "bookmarks"}<path d="M6 3h12v18l-6-4-6 4z" />
        {:else if id === "tracks"}<path d="M9 18V6l10-2v12" /><circle cx="7" cy="18" r="2" /><circle cx="17" cy="16" r="2" />
        {:else if id === "settings"}<circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-2 2 2 2 0 0 1-2-2v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1-2-2 2 2 0 0 1 2-2h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 2-2 2 2 0 0 1 2 2v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 2 2 2 2 0 0 1-2 2h-.09a1.65 1.65 0 0 0-1.51 1z" />
        {:else}<circle cx="6" cy="12" r="1.5" /><circle cx="12" cy="12" r="1.5" /><circle cx="18" cy="12" r="1.5" />{/if}
</svg>
