<script lang="ts">
  /** The phone Library tab's first page: the shared section list (lib/nav-sections.ts) as one tappable row each. */
  import { NAV_SECTIONS, type SectionId } from "./lib/nav-sections";
  import NavIcon from "./NavIcon.svelte";
  import { sectionKind } from "./lib/print-theme";
  let { views = null, lastOpened, onOpen, runningDownloads = 0, failedDownloads = 0, empty = "" }: {
    /** What to say when no section is offered. */
    empty?: string;
    lastOpened: SectionId;
    onOpen: (id: SectionId) => void;
    /** The sections offered; null means all. */
    views?: readonly SectionId[] | null;
    runningDownloads?: number;
    failedDownloads?: number;
  } = $props();
  const downloadNote = $derived([runningDownloads ? ` · ${runningDownloads} running` : "", failedDownloads ? ` · ${failedDownloads} failed` : ""].join(""));
</script>

<nav class="phone-library-home" aria-label="Library sections">
  {#each NAV_SECTIONS.filter(section => views?.includes(section.id) ?? true) as section (section.id)}
    <button type="button" data-kind={sectionKind(section.id)} class:last-opened={section.id === lastOpened} onclick={() => onOpen(section.id)}>
      <span class="phone-home-icon" aria-hidden="true"><NavIcon id={section.id} size={22} /></span>
      <span class="phone-home-name">{section.label}{#if section.id === "downloaded" && downloadNote}<small>{downloadNote}</small>{/if}</span>
      <span class="phone-home-chevron" aria-hidden="true">›</span>
    </button>
  {/each}
  {#if views && !views.length && empty}<p class="phone-home-empty" role="status">{empty}</p>{/if}
</nav>

<style>
  .phone-home-empty { margin: 16px; color: var(--muted); }
</style>
