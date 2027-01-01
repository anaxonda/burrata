<script lang="ts">
  import { discoveryShortcut, type DiscoveryTarget } from "./lib/discovery-shortcuts";
  import type { DiscoveryDestination } from "./lib/search-results";

  let { destinations, draft, idle, onOpen }: {
    destinations: readonly DiscoveryDestination[];
    draft: string;
    idle: boolean;
    onOpen: (destination: DiscoveryDestination, draft: string, target?: DiscoveryTarget) => void;
  } = $props();

  const choices = {
    radio: ["Radio", "Stations by country and genre"],
    concerts: ["Concerts", "Live shows and setlists"],
    venues: ["Venues", "Places an artist has played"],
    works: ["Works", "Composers and recordings"],
    places: ["By place", "Where artists began or are associated"],
  } as const;
  const suggestion = $derived(discoveryShortcut(draft, destinations));
</script>

{#if idle}
  <section aria-label="Browse music" class="explore">
    {#each destinations as id (id)}
      {@const [title, detail] = choices[id]}
      <button type="button" class={id} onclick={() => onOpen(id, "")}>
        <svg viewBox="0 0 96 56" aria-hidden="true" stroke="currentColor" fill="none" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">
          {#if id === "radio"}
            <circle cx="48" cy="22" r="4" fill="currentColor" />
            <path d="M39 13a13 13 0 0 0 0 18m18-18a13 13 0 0 1 0 18M33 7a21 21 0 0 0 0 30m30-30a21 21 0 0 1 0 30M48 24 37 50m11-26 11 26M42 39l13 8M54 39l-13 8M11 50h74" />
          {:else if id === "concerts"}
            <path d="M8 25v6M13 21v14M18 24v8M23 15v26M28 20v16M33 11v34M38 5v46M43 18v20M48 12v32M53 22v12M58 8v40M63 15v26M68 23v10M73 18v20M78 24v8M83 21v14M88 26v4" stroke-width="2.8" />
          {:else if id === "venues"}
            <path d="M8 49h80M14 49V29a34 24 0 0 1 68 0v20M21 49V29a27 18 0 0 1 54 0v20M28 49V29a20 12 0 0 1 40 0v20M35 49V30h26v19M9 44h78M35 36h26" />
          {:else if id === "places"}
            <path d="M62 20c0 10-14 24-14 24S34 30 34 20a14 14 0 1 1 28 0Z" />
            <circle cx="48" cy="20" r="4" />
            <path d="M35 40H24l-7 10h62l-7-10H61" />
          {:else}
            <path d="M9 14h78M9 21h78M9 28h78M9 35h78M9 42h78" stroke-width="1" />
            <g fill="currentColor">
              <ellipse cx="28" cy="39" rx="5" ry="3.3" transform="rotate(-24 28 39)"/>
              <ellipse cx="49" cy="28" rx="5" ry="3.3" transform="rotate(-24 49 28)"/>
              <ellipse cx="68" cy="35" rx="5" ry="3.3" transform="rotate(-24 68 35)"/>
            </g>
            <path d="M32 38V17m21 10V7l19 6v21M53 11l19 6"/>
          {/if}
        </svg>
        <strong>{title}</strong>
        <span>{detail}</span>
      </button>
    {/each}
  </section>
{:else if suggestion}
  {@const action = suggestion}
  <button class="intent" type="button" onclick={() => onOpen(action.destination, action.draft, action.target)}>
    <span>{action.label}</span><span aria-hidden="true">→</span>
  </button>
{/if}

<style>
  .explore {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px;
    padding: 14px var(--search-inline-inset, 12px);
    max-width: 68rem;
  }
  .explore button {
    --tint: var(--accent);
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    justify-content: flex-start;
    min-width: 0;
    text-align: left;
    white-space: normal;
    padding: clamp(12px, 2.4cqi, 22px);
    border: 1px solid var(--border);
    border-color: color-mix(in srgb, var(--tint) 28%, var(--border));
    background: var(--surface);
    background: color-mix(in srgb, var(--tint) 6%, var(--surface));
    color: var(--text);
    gap: 4px;
    overflow-wrap: anywhere;
  }
  .explore .concerts { --tint: color-mix(in srgb, #f09a5b 83%, var(--text)); }
  .explore .venues { --tint: color-mix(in srgb, #659ed3 83%, var(--text)); }
  .explore .works { --tint: color-mix(in srgb, #b087df 83%, var(--text)); }
  .explore svg { width: 74px; height: 44px; margin: 0 0 8px -5px; color: var(--tint); }
  .explore strong { font-size: 1.08rem; letter-spacing: -.015em; }
  .explore button span { font-size: .86rem; font-weight: 400; line-height: 1.36; color: var(--muted); }
  .explore button:hover, .explore button:focus-visible { border-color: var(--tint); background: color-mix(in srgb, var(--tint) 13%, var(--surface)); }
  .intent {
    display: flex;
    gap: 12px;
    justify-content: space-between;
    align-items: center;
    text-align: start;
    margin-inline: var(--search-inline-inset);
    min-height: 44px;
    overflow-wrap: anywhere;
    white-space: normal;
    border-color: var(--accent);
  }
  @container search-pane (min-width: 780px) {
    .explore { grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 14px; padding-top: 20px; }
    .explore svg { width: 92px; height: 54px; margin-bottom: 20px; }
    .explore strong { font-size: 1.25rem; }
  }
  @container search-pane (max-width: 599px) {
    .explore { padding-inline: 12px; }
    .intent { margin-inline: 12px; }
  }
</style>
