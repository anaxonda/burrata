<script lang="ts">
  // Android: choose the granted folder that receives copies of the managed playlist files (one way). The folder
  // is picked through the same system picker as Music folders, so it also appears in that list.
  import { onMount } from "svelte";
  import { androidFolderPickerAvailable, grantAndroidMusicFolder } from "./lib/android-folder";
  let { call, folderId = "", onChange }: {
    call: <T>(command: string, args?: Record<string, unknown>) => Promise<T>;
    folderId?: string;
    onChange: (folderId: string) => void;
  } = $props();
  let labels = $state<Record<string, string>>({});
  let busy = $state(false);
  let error = $state("");
  const available = androidFolderPickerAvailable();
  const label = $derived(folderId ? labels[folderId] ?? "Selected folder" : "");

  async function refresh() {
    try {
      const roots = await call<{ id: string; name: string }[]>("list_directory_browser_roots");
      labels = Object.fromEntries(roots.filter(root => root.id.startsWith("saf:")).map(root => [root.id.slice(4), root.name]));
    } catch { /* the folder name falls back to a generic label */ }
  }
  async function choose() {
    if (busy) return;
    busy = true; error = "";
    try {
      const granted = await grantAndroidMusicFolder(call);
      if (!granted) return;
      await refresh();
      onChange(granted.rootId.slice(4));
    } catch (cause) { error = cause instanceof Error ? cause.message : String(cause); }
    finally { busy = false; }
  }
  onMount(() => { if (available) void refresh(); });
</script>

{#if available}
  <div class="playlist-folder-setting">
    <p>{folderId ? `Copies of your playlist files are saved in ${label}.` : "Choose a folder to receive copies of your playlist files so other apps can use them."}</p>
    <button type="button" disabled={busy} onclick={() => void choose()}>{folderId ? "Change playlist folder…" : "Choose playlist folder…"}</button>
    {#if folderId}<button type="button" disabled={busy} onclick={() => onChange("")}>Stop copying</button>{/if}
    {#if error}<p role="alert">{error}</p>{/if}
  </div>
{/if}

<style>
  .playlist-folder-setting { display: grid; gap: 6px; justify-items: start; }
  .playlist-folder-setting p { margin: 0; color: var(--muted); font-size: 12px; line-height: 1.5; }
</style>
