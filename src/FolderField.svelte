<script lang="ts">
  import { folderDisplayName, folderPickMode, pickFolder } from "./lib/folder-picker";
  let { value, label, nativeCommand, onPick, onTyped, disabled = false }: {
    value: string; label: string;
    /** Desktop dialog: returns the chosen path or null. Absent when the platform has none. */
    nativeCommand?: () => Promise<string | null>;
    onPick: (path: string) => void;
    /** Web only: typing is allowed when no picker exists. */
    onTyped?: (path: string) => void;
    disabled?: boolean;
  } = $props();
  const mode = $derived(folderPickMode(Boolean(nativeCommand)));
  let error = $state("");
  async function choose() {
    error = "";
    try {
      const path = await pickFolder(mode, nativeCommand ?? (async () => null));
      if (path) onPick(path);
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
  }
</script>

{#if mode === "text"}
  <input aria-label={label} {value} {disabled} onchange={(event) => onTyped?.(event.currentTarget.value)} />
{:else}
  <span class="folder-name" title={value} aria-label={label}>{folderDisplayName(value) || "No folder selected"}</span>
  <button type="button" {disabled} onclick={() => void choose()}>Choose…</button>
{/if}
{#if error}<small role="alert">{error}</small>{/if}
