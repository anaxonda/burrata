<script lang="ts">
  let { size = 24 }: { size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 28 28" aria-hidden="true" focusable="false" data-testid="party-hat">
  <path d="M6 22.5 16 5l7 17.5a2 2 0 0 1-1.9 2.5H7.9A2 2 0 0 1 6 22.5Z" fill="var(--party, #e091f2)" stroke="#5d296c" stroke-width="1.4" stroke-linejoin="round" />
  <path d="M9 17.4a19 19 0 0 0 12 1.1l1.7 4.3c-5.1 1.4-11 .3-15.5-1.7Z" fill="var(--accent, #b8ec8c)" />
  <circle cx="16" cy="5" r="2.5" fill="#ffd36e" stroke="#6a4b16" stroke-width="1" />
  <path d="M5 6v4m-2-2h4m17 1v4m-2-2h4" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
</svg>
