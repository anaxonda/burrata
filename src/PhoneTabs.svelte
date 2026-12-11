<script lang="ts">
  /** Bottom tab bar of the phone layout. Navigation only; every action stays in App. */
  type Tab = "home" | "search" | "library" | "radio" | "more";
  let { active, moreOpen = false, badge = false, onSelect }: {
    active: Tab | null;
    moreOpen?: boolean;
    /** An update needs attention in Settings (shown on More). */
    badge?: boolean;
    onSelect: (tab: Tab) => void;
  } = $props();
  const tabs: { id: Tab; label: string }[] = [
    { id: "home", label: "Home" }, { id: "search", label: "Search" }, { id: "library", label: "Library" },
    { id: "radio", label: "Radio" }, { id: "more", label: "More" },
  ];
</script>

<nav class="phone-tabs" aria-label="Main tabs">
  {#each tabs as tab (tab.id)}
    {@const current = tab.id === "more" ? moreOpen : !moreOpen && active === tab.id}
    <button type="button" class="phone-tab" class:active={current} aria-current={current ? "page" : undefined} aria-label={tab.label} onclick={() => onSelect(tab.id)}>
      <svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        {#if tab.id === "home"}<path d="M4 11 12 4l8 7v8a1 1 0 0 1-1 1h-4v-6h-6v6H5a1 1 0 0 1-1-1z" />
        {:else if tab.id === "search"}<circle cx="11" cy="11" r="6.5" /><path d="m16 16 4.5 4.5" />
        {:else if tab.id === "library"}<path d="M5 4v16M10 4v16" /><path d="m14.5 5.5 4.6-1.2 2 15.4-4.6 1.2z" />
        {:else if tab.id === "radio"}<circle cx="12" cy="12" r="2" /><path d="M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 4.9a10 10 0 0 0 0 14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
        {:else}<circle cx="5" cy="12" r="1.3" /><circle cx="12" cy="12" r="1.3" /><circle cx="19" cy="12" r="1.3" />{/if}
      </svg>
      <span>{tab.label}</span>
      {#if tab.id === "more" && badge}<span class="phone-tab-badge" aria-label="Update available"></span>{/if}
    </button>
  {/each}
</nav>

<style>
  .phone-tabs { display:none; }
</style>
