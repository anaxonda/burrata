<script lang="ts">
  /** Bottom tab bar of the phone layout. Navigation only; every action stays in App. */
  import { defaults, type PhoneTab } from "./lib/phone-navigation";
  let { active, tabs = defaults, badge = false, onSelect }: {
    active: string | null;
    tabs?: PhoneTab[];
    badge?: boolean;
    onSelect: (tab: string) => void;
  } = $props();
</script>

<nav class="phone-tabs" aria-label="Main tabs">
  {#each tabs as tab (tab.id)}
    {@const current = active === tab.id}
    <button type="button" class="phone-tab" class:active={current} aria-current={current ? "page" : undefined} aria-label={tab.label} onclick={() => onSelect(tab.id)}>
      <svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
        {#if tab.id === "playlists"}<path d="M4 6h12M4 11h12M4 16h7" /><path d="M18 14.5v5" /><circle cx="16" cy="19.5" r="2" />
        {:else if tab.id === "search"}<circle cx="11" cy="11" r="6.5" /><path d="m16 16 4.5 4.5" />
        {:else if tab.id === "library"}<path d="M5 4v16M10 4v16" /><path d="m14.5 5.5 4.6-1.2 2 15.4-4.6 1.2z" />
        {:else if tab.id === "radio"}<circle cx="12" cy="12" r="2" /><path d="M7.8 7.8a6 6 0 0 0 0 8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 4.9a10 10 0 0 0 0 14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
        {:else if tab.id === "settings"}<circle cx="12" cy="12" r="3" /><path d="M12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1" />
        {:else}<path d="M6 3h12v18l-6-4-6 4z" />{/if}
      </svg>
      <span>{tab.label}</span>
      {#if tab.id === "settings" && badge}<span class="phone-tab-badge" aria-label="Update available"></span>{/if}
    </button>
  {/each}
</nav>

<style>
  .phone-tabs { display:none; }
</style>
