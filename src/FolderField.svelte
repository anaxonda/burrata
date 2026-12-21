<script lang="ts">
  import { folderDisplayName, folderPickMode, pickFolder } from "./lib/folder-picker";
  import { androidDownloadFolder } from "./lib/android-folder";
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
  // Android: the chosen folder is where finished downloads are copied (the app keeps a grant for it);
  // the library itself stays in app storage, so the stored music folder never changes here.
  let androidLabel = $state("");
  $effect(() => { void androidDownloadFolder().then((label) => { if (!androidLabel) androidLabel = label; }); });
  async function choose() {
    error = "";
    try {
      const picked = await pickFolder(mode, nativeCommand ?? (async () => null));
      if (!picked) return;
      if (mode === "android") androidLabel = picked;
      else onPick(picked);
    } catch (failure) { error = failure instanceof Error ? failure.message : String(failure); }
  }
</script>

{#if mode === "text"}
  <input aria-label={label} {value} {disabled} onchange={(event) => onTyped?.(event.currentTarget.value)} />
{:else}
  <span class="folder-name" title={mode === "android" ? androidLabel : value} aria-label={label}>{(mode === "android" ? androidLabel : folderDisplayName(value)) || "No folder selected"}</span>
  <button type="button" {disabled} onclick={() => void choose()}>Choose…</button>
{/if}
{#if error}<small role="alert">{error}</small>{/if}
