<script lang="ts">
  import { untrack } from "svelte";
  import type { Component, Snippet } from "svelte";
  import PageError from "./PageError.svelte";

  type Props = {
    loader: () => Promise<Component<any>>;
    componentProps?: Record<string, unknown>;
    /** Frequently changing props, kept apart so componentProps keeps its identity. Spread first (lowest priority) so reads of stable props never depend on it. */
    volatileProps?: Record<string, unknown>;
    label?: string;
    onInstance?: (instance: unknown) => void;
    renderErrorLabel?: string;
    pendingActions?: Snippet;
    hidePending?: boolean;
  };

  let { loader, componentProps = {}, volatileProps = {}, label = "view", onInstance, renderErrorLabel, pendingActions, hidePending = false }: Props = $props();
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
      {@render pendingActions?.()}
      <div class="lazy-view-status" hidden={hidePending} role="status" aria-live="polite">Loading {label}…</div>
    {:then View}
      {#if renderErrorLabel}
        <svelte:boundary onerror={(error) => console.error(`[view-render:${label}]`, error)}>
          <View bind:this={instance} {...volatileProps} {...componentProps} />
          {#snippet failed(_error, reset)}
            {@render pendingActions?.()}
            <PageError message={`${renderErrorLabel}.`} onRetry={reset} />
          {/snippet}
        </svelte:boundary>
      {:else}
        <View bind:this={instance} {...volatileProps} {...componentProps} />
      {/if}
    {:catch}
      {@render pendingActions?.()}
      <PageError message={`Could not load ${label}.`} onRetry={retry} />
    {/await}
  {:else}
    {@render pendingActions?.()}
    <div class="lazy-view-status" hidden={hidePending} role="status" aria-live="polite">Loading {label}…</div>
  {/if}
{/key}

<style>
  .lazy-view-status { padding: 1rem; }
</style>
