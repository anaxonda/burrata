<script lang="ts">
  import { confirmDialog } from "./lib/confirm.svelte";
  import { approveDeletion } from "./lib/undo-removal.svelte";
  // The one list of music folders for every platform: desktop folder picker, Android system picker (a folder
  // grant), or a typed path on a headless host. Removing a folder keeps the tracks already in the library.
  import { onMount } from "svelte";
  import PageError from "./PageError.svelte";
  import { supports } from "./lib/api";
  import { androidFolderPickerAvailable, grantAndroidMusicFolder } from "./lib/android-folder";
  type Root = { id: string; name: string; path?: string; kind?: string };
  let { call, onChange = () => {} }: { call: <T>(command: string, args?: Record<string, unknown>) => Promise<T>; onChange?: () => void } = $props();
  let roots = $state<Root[]>([]);
  let loaded = $state(false);
  let busy = $state(false);
  let error = $state("");
  let typedPath = $state("");
  const canChoose = $derived(supports("choose_directory_browser_root"));
  const canGrant = $derived(!canChoose && androidFolderPickerAvailable());
  const canTypePath = $derived(!canChoose && !canGrant && supports("add_directory_browser_root"));

  async function refresh() {
    try { roots = await call<Root[]>("list_directory_browser_roots"); error = ""; }
    catch (cause) { error = String(cause); }
    finally { loaded = true; }
  }
  async function run(work: () => Promise<void>) {
    if (busy) return;
    busy = true; error = "";
    try { await work(); await refresh(); onChange(); }
    catch (cause) { error = cause instanceof Error ? cause.message : String(cause); }
    finally { busy = false; }
  }
  const add = () => run(async () => {
    if (canChoose) {
      const choice = await call<{ path: string } | null>("choose_directory_browser_root");
      if (choice?.path) await call("add_directory_browser_root", { path: choice.path });
    } else if (canGrant) {
      await grantAndroidMusicFolder(call);
    }
  });
  const addTyped = () => run(async () => {
    const path = typedPath.trim();
    if (!path) return;
    await call("add_directory_browser_root", { path });
    typedPath = "";
  });
  const remove = async (root: Root) => {
    if (!await confirmDialog("Its music leaves the folder view. No files are deleted.", { title: `Remove the folder “${root.name}”?`, confirmLabel: "Remove", danger: true })) return;
    await run(async () => { await approveDeletion({ tools: ["remove_directory_root"], target: root.id }, () => call("remove_directory_browser_root", { rootId: root.id })); });
  };
  onMount(() => { void refresh(); });
</script>

<div class="music-folders">
  {#if loaded && !roots.length}<p class="music-folders-empty">No music folders yet. Add one to browse it and keep its music in the library.</p>{/if}
  <ul aria-label="Music folders">
    {#each roots as root (root.id)}
      <li>
        <span class="music-folder-name"><strong>{root.name}</strong>{#if root.path}<small>{root.path}</small>{/if}</span>
        <button type="button" class="danger" disabled={busy} aria-label={`Remove ${root.name}`} onclick={() => void remove(root)}>Remove</button>
      </li>
    {/each}
  </ul>
  {#if canChoose || canGrant}<button type="button" disabled={busy} onclick={() => void add()}>Add music folder…</button>{/if}
  {#if canTypePath}
    <form onsubmit={(event) => { event.preventDefault(); void addTyped(); }}>
      <input aria-label="Music folder path" placeholder="/path/to/music" bind:value={typedPath} />
      <button type="submit" class="primary" disabled={busy || !typedPath.trim()}>Add</button>
    </form>
  {/if}
  {#if error}<PageError message={error} />{/if}
</div>

<style>
  .music-folders ul { list-style: none; margin: 0 0 8px; padding: 0; display: grid; gap: 6px; }
  .music-folders li { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
  .music-folder-name { display: grid; min-width: 0; }
  .music-folder-name small { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .music-folders form { display: flex; gap: 6px; margin-top: 6px; }
  .music-folders form input { flex: 1; min-width: 0; }
  .music-folders-empty { color: var(--muted); margin: 0 0 8px; font-size: var(--settings-hint-size, .75rem); line-height: 1.5; }
</style>
