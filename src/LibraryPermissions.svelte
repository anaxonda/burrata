<script lang="ts">
  import PlaylistReach from "./PlaylistReach.svelte";
  import type { PartyLibraryAccess } from "./lib/party";

  let { favorites, access, playlists, loaded, update, party = false }: {
    favorites: string[];
    access: PartyLibraryAccess;
    playlists: { id: string; name: string }[];
    loaded: boolean;
    update: (change: Partial<PartyLibraryAccess>) => void;
    party?: boolean;
  } = $props();
</script>

{#snippet source(label: string, key: "savedLibrary" | "jellyfin" | "subsonic")}
  <label><span>{label}</span>
    <input type="checkbox" data-testid={party ? "party-saved-music" : undefined}
      checked={access[key]} onchange={(e) => update({ [key]: e.currentTarget.checked })} />
  </label>
{/snippet}
{@render source("Saved music", "savedLibrary")}
{#if !party}
  {@render source("Jellyfin", "jellyfin")}
  {@render source("Subsonic", "subsonic")}
{/if}
<PlaylistReach {favorites} label="Share playlists" scope={access.playlists} {playlists} {loaded} onUpdate={(scope) => update({ playlists: scope })} />
