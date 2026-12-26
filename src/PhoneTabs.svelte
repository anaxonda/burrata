<script lang="ts">
  /** Bottom tab bar of the phone layout. Navigation only; every action stays in App. */
  import { defaults, type PhoneTab } from "./lib/phone-navigation";
  import NavIcon from "./NavIcon.svelte";
  let { active, tabs = defaults, badge = false, onSelect, onFocusIn }: {
    active: string | null;
    tabs?: PhoneTab[];
    badge?: boolean;
    onSelect: (tab: string) => void;
    /** Focus came in: a bar that slid away has to return. */
    onFocusIn?: () => void;
  } = $props();
</script>

<nav class="phone-tabs" aria-label="Main tabs" onfocusin={onFocusIn}>
  {#each tabs as tab (tab.id)}
    {@const current = active === tab.id}
    <button type="button" class="phone-tab" class:active={current} aria-current={current ? "page" : undefined} aria-label={tab.label} onclick={() => onSelect(tab.id)}>
      <NavIcon id={tab.id} />
      <span>{tab.label}</span>
      {#if tab.id === "settings" && badge}<span class="phone-tab-badge" aria-label="Update available"></span>{/if}
    </button>
  {/each}
</nav>

<style>
  .phone-tabs { display:none; }
</style>
