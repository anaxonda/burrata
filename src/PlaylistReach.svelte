<script lang="ts">
  // Which playlists a permission covers: none, the chosen ones, or all. Guest permissions and Party settings share it.
  import GuestPlaylistPicker from "./GuestPlaylistPicker.svelte";

  type Scope = { mode: "none" | "selected" | "all"; playlists: string[] };
  let { id, stations = false, favorites = [], label, scope, playlists, loaded, onUpdate }: {
    id?: string; stations?: boolean; favorites?: string[];
    label: string;
    scope: Scope;
    playlists: { id: string; name: string }[];
    /** False until the playlists have been read. */
    loaded: boolean;
    onUpdate: (scope: Scope) => void;
  } = $props();
  const toggle = (id: string) => (scope.playlists.includes(id) ? scope.playlists.filter((x) => x !== id) : [...scope.playlists, id]);
</script>

<label><span>{label}</span>
  <select {id} value={scope.mode} onchange={(e) => onUpdate({ mode: e.currentTarget.value as Scope["mode"], playlists: scope.playlists })}>
    <option value="none">None</option><option value="selected">{stations ? "Selected" : "Selected playlists"}</option><option value="all">All</option>
  </select></label>
{#if scope.mode === "selected"}
  <GuestPlaylistPicker {stations} {label} verb={label.startsWith("Edit") ? "editable" : "shared"} {playlists} {loaded} selected={scope.playlists.filter(id => !favorites.includes(id))}
    onToggle={(id) => onUpdate({ mode: "selected", playlists: toggle(id) })} />
{/if}
