<script lang="ts">
  import { untrack } from "svelte";
  import type { Component } from "svelte";

  type Props = {
    loader: () => Promise<Component<any>>;
    componentProps?: Record<string, unknown>;
    /** Frequently changing props, kept apart so componentProps keeps its identity. Spread first (lowest priority) so reads of stable props never depend on it. */
    volatileProps?: Record<string, unknown>;
    label?: string;
    onInstance?: (instance: unknown) => void;
    renderErrorLabel?: string;
  };

  let { loader, componentProps = {}, volatileProps = {}, label = "view", onInstance, renderErrorLabel }: Props = $props();
  let attempt = $state(0);
  let loadRequest = $state<Promise<Component<any>> | null>(null);
  let instance = $state<unknown>(null);

  $effect(() => {
    untrack(() => { if (!loadRequest) loadRequest = loader(); });
    const boundInstance = instance;
    untrack(() => onInstance?.(boundInstance));
  });

  function retry() {
    attempt += 1;
    loadRequest = loader();
  }
</script>

{#key attempt}
  {#if loadRequest}
    {#await loadRequest}
      <div class="lazy-view-status" role="status" aria-live="polite">Loading {label}…</div>
    {:then View}
      {#if renderErrorLabel}
        <svelte:boundary onerror={(error) => console.error(`[view-render:${label}]`, error)}>
          <View bind:this={instance} {...volatileProps} {...componentProps} />
          {#snippet failed(_error, reset)}
            <div class="lazy-view-error" role="alert">
              <span>{renderErrorLabel} ·</span>
              <button type="button" onclick={reset}>Retry</button>
            </div>
          {/snippet}
        </svelte:boundary>
      {:else}
        <View bind:this={instance} {...volatileProps} {...componentProps} />
      {/if}
    {:catch}
      <div class="lazy-view-error" role="alert">
        <span>Could not load {label}.</span>
        <button type="button" onclick={retry}>Retry</button>
      </div>
    {/await}
  {:else}
    <div class="lazy-view-status" role="status" aria-live="polite">Loading {label}…</div>
  {/if}
{/key}

<style>
  .lazy-view-status, .lazy-view-error { padding: 1rem; }
  .lazy-view-error { display: flex; align-items: center; gap: .75rem; }
</style>
