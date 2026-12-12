<script lang="ts">
  import { untrack, onMount } from "svelte";
  import PlaylistArtwork from "./PlaylistArtwork.svelte";
  import { searchFold } from "./lib/search-fold";
  import burrataLogo from "./assets/branding/burrata.png";
  import {playlistTitle} from "./lib/playlist-title";
  import type {RadioStation} from "./RadioView.svelte";
  import ProviderLogo from "./ProviderLogo.svelte";
  import StationArtwork from "./StationArtwork.svelte";
  import PhoneListRow from "./PhoneListRow.svelte";
  import { isPhone } from "./lib/phone.svelte";
  import { playlistSecondary, radioSecondary } from "./lib/phone-list";
  import AccountPlaylistSidebar from "./AccountPlaylistSidebar.svelte";
  import PlaylistSections from "./PlaylistSections.svelte";
  import FolderTree from "./FolderTree.svelte";
  import ActionMenu from "./ActionMenu.svelte";
  import { NOTES_CHANGED_EVENT, notedPlaylistIds } from "./lib/notes";
  import type { MenuAnchorRect } from "./lib/menu-geometry";
  import {PLAYLIST_SECTION_DRAG_TYPE,type PlaylistSection} from "./lib/playlist-sections";
  const downloadsId="00000000-0000-4000-8000-000000000001";

  type Collection = { id: string; name: string; trackCount: number; durationSeconds?: number | null; device?: string | null; offline?: boolean; artworkUrl?: string | null; sourceProvider?: string; sourceUrl?: string; provenance?: unknown; ownerName?: string | null; ownerId?: string | null };
  type BrowserImport = { id: string; provider: string; title: string; collectionId: string; sourceUrl: string; ownerName?: string | null; ownerId?: string | null };

  let {
    view, inert = false, favoritesPlaylistId = "",
    call, showAccountPlaylists = {}, signedInSources = [], onRemotePlaylist = () => {},
    onDirectoryBrowser = () => {},
    selectedFolder = null, rootsRevision = 0, onSelectFolder = () => {}, onRootsChanged = () => {},
    playlistNames={}, onRadioContext,
    radioStations=[], activeRadioStationId="", playingRadioStationId="", radioPaused=false, onRadioStation=()=>{}, onAddRadio=()=>{},
    sections=[], assignments={}, onCreateSection=()=>{}, onRenameSection=()=>{}, onDeleteSection=()=>{}, onMovePlaylist=()=>{}, onCreatePlaylist=()=>{},
    collections,
    browserImports,
    localPlaylistIds = [],
    activeCollectionId,
    activeSource = "all",
    onNavigate,
    onPlaylist,
    onPlaylistContext,
    onSource,
    onImport,
    onSettings,
    settingsBadge = false,
    onDownloads,
    activeJobs = 0,
    width = 200,
    compact = false,
    drawerMode = compact,
    onToggleCollapsed,
    onWidthChange,
    /** Phone "More" sheet: the compact drawer opened from the bottom tab bar. */
    drawerRequested = $bindable(false),
    /** Which phone sheet the drawer shows: the More groups, or only the playlists. */
    sheetMode = "more",
    sharing = "off", onSharing,
    onSettingsCategory,
  }: {
    inert?: boolean;
    favoritesPlaylistId?: string;
    call?: <T = unknown>(command: string, args?: Record<string, unknown>) => Promise<T>;
    showAccountPlaylists?: {spotify?: boolean; youtube?: boolean};
    /** Online sources the user is signed in to; others show only once they have imports. */
    signedInSources?: string[];
    onRemotePlaylist?: (provider: "spotify" | "youtube", url: string) => void;
    onDirectoryBrowser?: () => void;
    selectedFolder?: { rootId: string; relativePath: string } | null;
    rootsRevision?: number;
    onSelectFolder?: (location: { rootId: string; relativePath: string } | null) => void;
    onRootsChanged?: () => void;
    view: string;playlistNames?:Record<string,string>;onRadioContext?:(station:RadioStation,event:MouseEvent)=>void;
    radioStations?:RadioStation[];activeRadioStationId?:string;playingRadioStationId?:string;radioPaused?:boolean;onRadioStation?:(station:RadioStation)=>void;onAddRadio?:()=>void;
    sections?:PlaylistSection[];assignments?:Record<string,string>;
    onCreateSection?:(name:string)=>void;onRenameSection?:(id:string,name:string)=>void;onDeleteSection?:(id:string)=>void;onMovePlaylist?:(id:string,sectionId:string|null)=>void;onCreatePlaylist?:(sectionId?:string)=>void;
    collections: Collection[];
    browserImports: BrowserImport[];
    localPlaylistIds?: string[];
    activeCollectionId: string;
    activeSource?: string;
    onNavigate: (view: string) => void;
    onPlaylist: (id: string) => void;
    onPlaylistContext?: (id: string, event: MouseEvent) => void;
    onSource: (provider: string) => void;
    onImport: () => void;
    onSettings: () => void;
    /** An update needs attention in Settings (for example YouTube support). */
    settingsBadge?: boolean;
    onDownloads?: () => void;
    activeJobs?: number;
    width?: number;
    compact?: boolean;
    drawerMode?: boolean;
    onToggleCollapsed?: () => void;
    onWidthChange?: (width: number) => void;
    drawerRequested?: boolean;
    sheetMode?: "more" | "playlists";
    sharing?: "off" | "sharing" | "party";
    onSharing?: () => void;
    onSettingsCategory?: (category: "connections" | "advanced") => void;
  } = $props();
  let playlistArtwork = $state<Record<string, string[]>>({});
  let recoveredStationArtwork = $state<Record<string, string>>({});
  let failedStationFavicons = $state<Record<string, string>>({});
  type StationArtworkRequest = {
    targets: Map<string, string>;
    shareByHomepage: boolean;
    initiatorId: string;
    initiatorIdentity: string;
  };
  const stationArtworkRequests = new Map<string, StationArtworkRequest>();
  const stationArtworkFailures = new Map<string, number>();
  const staleStationArtworkRetries = new Map<string, number>();
  const resolvedStationHomepages = new Map<string, string>();
  let stationArtworkActive = true;
  function stationArtworkIdentity(station: RadioStation) {
    return JSON.stringify([station.id, station.streamUrl, station.faviconUrl || station.favicon || "", station.homepageUrl || ""]);
  }
  function stationArtworkHomepageKey(station: RadioStation): string | null {
    const homepage = station.homepageUrl?.trim();
    if (!homepage) return null;
    try {
      const url = new URL(homepage);
      if (!(["http:", "https:"].includes(url.protocol) && url.hostname && !url.username && !url.password)) return null;
      url.hash = "";
      return url.href;
    } catch { return null; }
  }
  function applyStationArtwork(station: RadioStation, homepageKey: string, image: string) {
    const identity = stationArtworkIdentity(station);
    const explicit = station.faviconUrl || station.favicon || "";
    if (stationArtworkHomepageKey(station) !== homepageKey || (explicit && failedStationFavicons[identity] !== explicit)) return;
    recoveredStationArtwork = { ...recoveredStationArtwork, [identity]: image };
  }
  function stationMayUseHomepageArtwork(station: RadioStation) {
    const identity = stationArtworkIdentity(station);
    const explicit = station.faviconUrl || station.favicon || "";
    return !explicit || failedStationFavicons[identity] === explicit;
  }
  async function recoverStationArtwork(station: RadioStation) {
    if (!call || !stationArtworkActive) return;
    const homepageKey = stationArtworkHomepageKey(station);
    if (!homepageKey) return;
    const identity = stationArtworkIdentity(station);
    const explicit = station.faviconUrl || station.favicon || "";
    const explicitFailed = Boolean(explicit && failedStationFavicons[identity] === explicit);
    if (explicit && !explicitFailed) return;
    if (recoveredStationArtwork[identity]) return;
    const cached = resolvedStationHomepages.get(homepageKey);
    if (cached) { applyStationArtwork(station, homepageKey, cached); return; }
    const sharedKey = `homepage:${homepageKey}`;
    const activeShared = stationArtworkRequests.get(sharedKey);
    if (explicitFailed && activeShared) { activeShared.targets.set(station.id, identity); return; }
    const shareByHomepage = !explicit;
    const requestKey = shareByHomepage ? sharedKey : `station:${identity}`;
    const active = stationArtworkRequests.get(requestKey);
    if (active) { active.targets.set(station.id, identity); return; }
    // Match the backend's 600s negative-cache lifetime. A later station metadata
    // update or sidebar mount may retry after that window, without request loops.
    if ((stationArtworkFailures.get(requestKey) ?? 0) > Date.now()) return;
    const request: StationArtworkRequest = {
      targets: new Map([[station.id, identity]]),
      shareByHomepage,
      initiatorId: station.id,
      initiatorIdentity: identity,
    };
    stationArtworkRequests.set(requestKey, request);
    let staleRetryCandidate: RadioStation | null = null;
    try {
      const image = await call<string | null>("resolve_radio_station_artwork", { stationId: station.id });
      if (!stationArtworkActive || stationArtworkRequests.get(requestKey) !== request) return;
      if (!image?.startsWith("data:image/png;base64,")) {
        stationArtworkFailures.set(requestKey, Date.now() + 600_000);
        return;
      }
      const currentStations = radioStations;
      const initiator = currentStations.find(item => item.id === request.initiatorId);
      if (!initiator || stationArtworkIdentity(initiator) !== request.initiatorIdentity || stationArtworkHomepageKey(initiator) !== homepageKey) {
        if (request.shareByHomepage && (staleStationArtworkRetries.get(homepageKey) ?? 0) < 1) {
          for (const [stationId, requestedIdentity] of request.targets) {
            const candidate = currentStations.find(item => item.id === stationId);
            if (candidate && stationArtworkIdentity(candidate) === requestedIdentity && stationArtworkHomepageKey(candidate) === homepageKey && stationMayUseHomepageArtwork(candidate)) {
              staleRetryCandidate = candidate;
              break;
            }
          }
          if (staleRetryCandidate) staleStationArtworkRetries.set(homepageKey, 1);
        }
        return;
      }
      if (request.shareByHomepage) resolvedStationHomepages.set(homepageKey, image);
      for (const [stationId, requestedIdentity] of request.targets) {
        const current = currentStations.find(item => item.id === stationId);
        if (current && stationArtworkIdentity(current) === requestedIdentity) {
          applyStationArtwork(current, homepageKey, image);
        }
      }
    } catch {
      if (stationArtworkActive && stationArtworkRequests.get(requestKey) === request) {
        stationArtworkFailures.set(requestKey, Date.now() + 600_000);
      }
    } finally {
      if (stationArtworkRequests.get(requestKey) === request) stationArtworkRequests.delete(requestKey);
      if (staleRetryCandidate && stationArtworkActive) {
        queueMicrotask(() => { if (stationArtworkActive) void recoverStationArtwork(staleRetryCandidate!); });
      }
    }
  }
  const phoneRows = $derived(isPhone());
  function stationArtworkSource(station: RadioStation) {
    const identity = stationArtworkIdentity(station);
    const explicit = station.faviconUrl || station.favicon || "";
    const recovered = recoveredStationArtwork[identity];
    return explicit && failedStationFavicons[identity] !== explicit ? explicit : recovered;
  }
  function onStationArtworkError(station: RadioStation) {
    const identity = stationArtworkIdentity(station);
    const explicit = station.faviconUrl || station.favicon || "";
    if (explicit && stationArtworkSource(station) === explicit) {
      failedStationFavicons = { ...failedStationFavicons, [identity]: explicit };
    }
    void recoverStationArtwork(station);
  }
  $effect(() => {
    const stations = radioStations;
    for (const station of stations) {
      if (!(station.faviconUrl || station.favicon)) untrack(() => void recoverStationArtwork(station));
    }
  });
  let artworkRequest = 0;
  async function loadPlaylistArtwork(ids: string[]) {
    if (!call) return;
    const request = ++artworkRequest;
    const next: Record<string, string[]> = {};
    try {
      for (let offset = 0; offset < ids.length; offset += 200) {
        const result = await call<Record<string, string[]>>("get_playlist_artwork", { collectionIds: ids.slice(offset, offset + 200) });
        if (request !== artworkRequest) return;
        for (const id of ids.slice(offset, offset + 200)) if (Array.isArray(result?.[id])) next[id] = result[id];
      }
      if (request === artworkRequest) playlistArtwork = next;
    } catch { /* Artwork is optional; preserve usable playlist navigation. */ }
  }
  $effect(() => {
    const ids = collections.filter(item => item.trackCount > 0 && !isTopPlaylist(item.id)).map(item => item.id);
    untrack(() => void loadPlaylistArtwork(ids));
    return () => { artworkRequest++; };
  });
  let notedPlaylists = $state(new Set<string>());
  onMount(() => {
    let alive = true;
    const loadNoted = () => { void notedPlaylistIds().then(ids => { if (alive) notedPlaylists = ids; }).catch(() => {}); };
    loadNoted();
    window.addEventListener(NOTES_CHANGED_EVENT, loadNoted);
    return () => { alive = false; window.removeEventListener(NOTES_CHANGED_EVENT, loadNoted); };
  });
  onMount(() => {
    stationArtworkActive = true;
    const refresh = () => void loadPlaylistArtwork(collections.filter(item => item.trackCount > 0 && !isTopPlaylist(item.id)).map(item => item.id));
    window.addEventListener("library-changed", refresh);
    return () => {
      stationArtworkActive = false;
      stationArtworkRequests.clear();
      resolvedStationHomepages.clear();
      window.removeEventListener("library-changed", refresh);
      artworkRequest++;
    };
  });
  const drawerOpen = $derived(drawerMode && compact && drawerRequested);
  const expanded = $derived(!compact || drawerOpen);
  const toggleLabel = $derived(drawerMode
    ? (drawerOpen ? "Close library menu" : "Expand library menu")
    : (compact ? "Expand sidebar" : "Collapse sidebar"));
  let toggleButton = $state<HTMLButtonElement>();
  let sidebar: HTMLElement;

  let playlistFilter = $state("");
  let resizing = $state(false);
  const minWidth = 160;
  const maxWidth = 320;
  function setWidth(value: number) { onWidthChange?.(Math.max(minWidth, Math.min(maxWidth, value))); }
  function startResize(event: PointerEvent) {
    if (event.button !== 0) return;
    event.preventDefault();
    const startX = event.clientX;
    const startWidth = width;
    resizing = true;
    const move = (moveEvent: PointerEvent) => setWidth(startWidth + moveEvent.clientX - startX);
    const end = () => { resizing = false; window.removeEventListener("pointermove", move); window.removeEventListener("pointerup", end); };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end, { once: true });
  }
  function toggleSidebar() {
    if (drawerMode) drawerRequested = !drawerOpen;
    else onToggleCollapsed?.();
  }

  function sidebarKeyboard(event: KeyboardEvent) {
    if (event.defaultPrevented) return;
    if (event.key === "Escape" && drawerOpen) closeDrawer();
    if (onToggleCollapsed && !sidebar?.inert && !sidebar?.parentElement?.inert && !document.querySelector("dialog[open]") &&
        (event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "b") {
      event.preventDefault();
      if (!event.repeat) toggleSidebar();
    }
  }

  function closeDrawer() { drawerRequested = false; }

  const knownSources = [
    { id: "beatport", label: "Beatport", mark: "B" },
    { id: "traxsource", label: "Traxsource", mark: "T" },
    { id: "spotify", label: "Spotify", mark: "S" },
    { id: "youtube", label: "YouTube", mark: "▶" },
    { id: "shazam", label: "Shazam", mark: "Z" },
    { id: "lastfm", label: "Last.fm", mark: "L" },
    { id: "bandcamp", label: "Bandcamp", mark: "b" },
  ];
  const sourceGroups = $derived.by(() => {
    const knownIds = new Set([...knownSources.map((source) => source.id), "local"]);
    const providerIds = new Set([
      ...browserImports.map((item) => normalizeProvider(item.provider)).filter(Boolean),
      ...collections.map((item) => normalizeProvider(item.sourceProvider ?? "")).filter(Boolean),
    ]);
    const additional = [...providerIds].filter((id) => !knownIds.has(id)).sort().map((id) => ({ id, label: sourceLabel(id), mark: sourceLabel(id).slice(0, 1).toUpperCase() }));
    const sources = [...knownSources, ...additional, { id: "local", label: "Local", mark: "▧" }];
    return sources.map((source) => {
    const sourceImports = source.id === "local" ? [] : browserImports.filter((item) => normalizeProvider(item.provider) === source.id && !hasSection(item.collectionId) && !isTopPlaylist(item.collectionId));
    const importedIds = new Set(sourceImports.map((item) => item.collectionId));
    const sourceCollections = source.id === "local"
      ? collections.filter((item) => localPlaylistIds.includes(item.id) && !hasSection(item.id) && !isTopPlaylist(item.id))
      : collections.filter((item) => normalizeProvider(item.sourceProvider ?? "") === source.id && !hasSection(item.id) && !isTopPlaylist(item.id));
    return {
      ...source,
      imports: sourceImports,
      collections: sourceCollections.filter((item) => !importedIds.has(item.id)),
      count: sourceImports.length + sourceCollections.filter((item) => !importedIds.has(item.id)).length,
    };
  });
  });
  // Online sources stay out of the way until the user imports from them or
  // signs in; they remain reachable under "More sources".
  const sourceShown = (source: { id: string; count: number }) => source.id === "local" || source.count > 0 || signedInSources.includes(source.id)
    || ((source.id === "spotify" || source.id === "youtube") && Boolean(showAccountPlaylists?.[source.id]));
  const visibleSourceGroups = $derived(sourceGroups.filter(sourceShown));
  const moreSourceGroups = $derived(sourceGroups.filter(source => !sourceShown(source)));
  const importedCollectionIds = $derived(new Set([
    ...browserImports.map((item) => item.collectionId),
    ...localPlaylistIds,
  ]));
  const favoritesId = $derived(favoritesPlaylistId || "favorites");
  const favoritesCollection = $derived(collections.find((item) => item.id === favoritesPlaylistId));
  const personalCollections = $derived(collections.filter((item) => !importedCollectionIds.has(item.id) && !hasSection(item.id) && !isTopPlaylist(item.id)));
  const filteredPersonalCollections = $derived(personalCollections.filter(item => matchesPlaylist(item.name, item.ownerName, item.ownerId)));
  function matchesImportedPlaylist(imported: BrowserImport) {
    const collection = collections.find(item => item.id === imported.collectionId);
    return matchesPlaylist(playlistNames[imported.collectionId], imported.title, collection?.name, imported.provider, imported.ownerName, imported.ownerId, collection?.ownerName, collection?.ownerId);
  }
  function matchesSourceCollection(collection: Collection, sourceLabel: string) {
    return matchesPlaylist(playlistNames[collection.id], collection.name, sourceLabel, collection.ownerName, collection.ownerId);
  }
  function hasMatchingSourceItems(imports: BrowserImport[], sourceCollections: Collection[], sourceLabel: string) {
    return imports.some(matchesImportedPlaylist) || sourceCollections.some(collection => matchesSourceCollection(collection, sourceLabel));
  }
  function matchesPlaylist(...values: (string | null | undefined)[]) {
    const query = searchFold(playlistFilter.trim());
    return !query || values.some(value => value && searchFold(value).includes(query));
  }
  let sidebarContent = $state<HTMLDivElement>();

  $effect.pre(() => {
    if (!expanded && sidebarContent?.contains(document.activeElement)) {
      toggleButton?.focus({ preventScroll: true });
    }
    if (!drawerMode) drawerRequested = false;
  });
  let folderTree = $state<ReturnType<typeof FolderTree>>();
  let playlistSections = $state<ReturnType<typeof PlaylistSections>>();
  type SidebarMenuScope = "sidebar" | "playlists" | "folders" | "radio";
  let sidebarMenu = $state<{
    scope: SidebarMenuScope;
    point?: { x: number; y: number };
    rect?: MenuAnchorRect;
  } | null>(null);
  const sidebarMenuLabels = {
    sidebar: "Sidebar actions", playlists: "Playlist actions", folders: "Folder actions", radio: "Radio actions",
  };
  let collapseDefaults = $state(false);
  let personalPlaylistsOpen = $state(true);

  function openSidebarMenu(event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented || !(event.target instanceof HTMLElement)) return;
    const target = event.target;
    if (target.closest("input, textarea, select, a[href]")) return;
    const heading = target.closest<HTMLElement>("[data-sidebar-actions]");
    const fromKeyboard = event instanceof KeyboardEvent;
    if (fromKeyboard && (!heading || (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10")))) return;

    const scope = (heading?.dataset.sidebarActions ?? "sidebar") as SidebarMenuScope;
    if (scope === "folders" && !call) return;
    event.preventDefault();
    const trigger = target.closest<HTMLElement>("button, summary");
    trigger?.focus({ preventScroll: true });
    sidebarMenu = fromKeyboard
      ? { scope, rect: (trigger ?? heading)?.getBoundingClientRect() }
      : { scope, point: { x: event.clientX, y: event.clientY } };
  }

  function runSidebarAction(action: () => void | Promise<void>, closeNavigation = false) {
    sidebarMenu = null;
    if (closeNavigation) closeDrawer();
    void action();
  }

  function collapseSidebar() {
    collapseDefaults = true;
    personalPlaylistsOpen = false;
    folderTree?.collapseAll();
    sidebarContent?.querySelectorAll<HTMLDetailsElement>("details[open]").forEach(group => group.open = false);
  }

  function hasSection(id:string){return sections.some(section=>section.id===assignments[id]);}
  function isTopPlaylist(id:string){return id===downloadsId || id==="history" || id==="favorites" || Boolean(favoritesPlaylistId && id===favoritesPlaylistId);}
  function dragPlaylist(event:DragEvent,id:string){if(event.dataTransfer){event.dataTransfer.setData(PLAYLIST_SECTION_DRAG_TYPE,id);event.dataTransfer.effectAllowed="move";}}
  function normalizeProvider(provider: string) { return provider.trim().toLowerCase().replace(/[^a-z0-9_-]/g, "-"); }
  function sourceLabel(id: string) {
    if (id === "lastfm") return "Last.fm";
    return id.split(/[-_]/).filter(Boolean).map((part) => part[0]!.toUpperCase() + part.slice(1)).join(" ") || "Other";
  }
</script>

<svelte:window onkeydown={sidebarKeyboard} />

{#snippet moreRow(cls: string, glyph: string, label: string, action: () => void, active: boolean, badgeLabel = "", count = 0)}
  <button type="button" class={`phone-more-row ${cls}`} class:active onclick={() => { action(); closeDrawer(); }}><span aria-hidden="true">{glyph}</span><span>{label}</span>{#if badgeLabel}<span class="settings-badge" aria-label={badgeLabel}></span>{/if}{#if count > 0}<span class="jobs-count" aria-label={`${count} active download jobs`}>{count}</span>{/if}</button>
{/snippet}
<aside bind:this={sidebar} {inert} class:drawer-open={drawerOpen} class:resizing class:compact class:sheet-playlists={sheetMode === "playlists"} class:sheet-more={sheetMode === "more"} class="library-sidebar" style={`--sidebar-width:${Math.max(minWidth, Math.min(maxWidth, width))}px`} aria-label="Library navigation">
  <div class="library-topbar">
    <div class="library-brand" aria-label="Burrata">
      <img class="brand-mark" src={burrataLogo} alt="" width="30" height="30" /><span>burrata</span>
    </div>
    <button type="button" class="header-settings" class:active={view === "settings"} title={settingsBadge ? "Settings: an update is available" : "Settings"} aria-label={settingsBadge ? "Settings, update available" : "Settings"} onclick={() => { onSettings(); closeDrawer(); }}>
      <span aria-hidden="true">⚙</span>{#if settingsBadge}<span class="settings-badge" aria-hidden="true"></span>{/if}
    </button>
    {#if onToggleCollapsed || compact}
      <button bind:this={toggleButton} type="button" class="rail-toggle" aria-label={toggleLabel}
        aria-expanded={expanded} aria-controls="library-sidebar-content"
        title={expanded ? "Collapse sidebar (Ctrl+B)" : "Expand sidebar"}
        onclick={toggleSidebar}>
        {#if compact}
          <span aria-hidden="true">{drawerOpen ? "×" : "☰"}</span>
        {:else}
          <svg aria-hidden="true" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4">
            <rect x="1.5" y="2.5" width="13" height="11" rx="2" /><path d="M6 3v10" />
          </svg>
        {/if}
      </button>
    {/if}
  </div>

  <nav class="library-primary" aria-label="Main navigation">
    <button class:active={view === "search"} title="Search" aria-label="Search" onclick={() => { onNavigate("search"); closeDrawer(); }}>
      <span class="primary-icon" aria-hidden="true">⌕</span><span class="nav-label">Search</span>
    </button>
    <button class:active={view === "library" || view === "collections" || view === "favorites"} title="Library" aria-label="Library" onclick={() => { onNavigate("library"); closeDrawer(); }}>
      <span class="primary-icon" aria-hidden="true">♫</span><span class="nav-label">Library</span>
    </button>
  </nav>

  {#if drawerOpen}<button class="sidebar-scrim" aria-label="Close library menu" onclick={closeDrawer}></button>{/if}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions (Keyboard menu shortcuts delegate from the focused section heading.) -->
  <div id="library-sidebar-content" class="library-scroll" role="group" aria-label="Playlists and sources"
    inert={!expanded} bind:this={sidebarContent} oncontextmenu={openSidebarMenu} onkeydown={openSidebarMenu}>
    <div class="drawer-heading"><strong>{sheetMode === "playlists" ? "Playlists" : "More"}</strong><button aria-label="Close library menu" onclick={closeDrawer}>×</button></div>
    <div class="phone-more-groups">
      {@render moreRow("phone-more-settings", "⚙", "Settings", onSettings, view === "settings")}
      {@render moreRow("phone-more-connections", "⇄", "Connections", () => onSettingsCategory?.("connections"), false)}
      {@render moreRow("phone-more-share", "◎", sharing === "off" ? "Share on network · Off" : "Share on network · On · QR", () => onSharing?.(), sharing !== "off")}
      {@render moreRow("phone-more-party", "♫", sharing === "party" ? "Party · On" : "Party", () => onSharing?.(), sharing === "party")}
      {@render moreRow("phone-more-about", "ⓘ", "About / updates", () => onSettingsCategory?.("advanced"), false, settingsBadge ? "Update available" : "")}
    </div>
    <div class="sidebar-tools">
      <details class="sidebar-filter-dropdown">
        <summary class="dropdown-trigger" aria-label="Filter playlists and sources"><span aria-hidden="true">⌕</span><span>Filter sidebar</span>{#if playlistFilter.trim()}<small>Active</small>{/if}<span class="disclosure" aria-hidden="true">⌄</span></summary>
        <label class="playlist-filter-label">Filter by name or owner<input class="playlist-filter" type="search" bind:value={playlistFilter} placeholder="Name or owner" aria-label="Filter playlists by name or owner" /></label>
      </details>
      <button class="collapse-sidebar" type="button" aria-label="Collapse all sidebar items" title="Collapse all sidebar items" onclick={collapseSidebar}>
        <svg aria-hidden="true" width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="m5 3 3 3 3-3M4 8h8m-7 5 3-3 3 3" /></svg>
      </button>
    </div>
    <FolderTree bind:this={folderTree} filter={playlistFilter} {call} {selectedFolder} {rootsRevision} {onSelectFolder} {onRootsChanged} onOpenFolders={() => { onDirectoryBrowser(); closeDrawer(); }}/>
    {#if !playlistFilter.trim() || radioStations.some(station => matchesPlaylist(station.name, station.country, "Radio"))}
    <details class="source-group radio-section" open={!collapseDefaults}>
      <summary class="source-heading" data-sidebar-actions="radio"><span class="source-mark" aria-hidden="true">◉</span><span class="source-name">Radio</span><small>{radioStations.filter(station => matchesPlaylist(station.name, station.country, "Radio")).length}</small><span class="disclosure" aria-hidden="true">⌄</span></summary>
      <div class="source-playlists">
        {#each radioStations.filter(station => matchesPlaylist(station.name, station.country, "Radio")) as station (station.id)}
          {#if phoneRows}
          <PhoneListRow title={station.name} subtitle={radioSecondary(station)} device={(station as { device?: string | null }).device ?? ""} active={(view==="radio" && activeRadioStationId===station.id) || playingRadioStationId===station.id}
            onclick={()=>{onRadioStation(station);closeDrawer();}} oncontextmenu={(event)=>{if(onRadioContext){event.preventDefault();onRadioContext(station,event);closeDrawer();}}}>
            {#snippet art()}<StationArtwork src={stationArtworkSource(station)} onImageError={() => onStationArtworkError(station)} alt="" fallbackLabel={`${station.name} station artwork`} imageClass="radio-station-icon" placeholderClass="radio-station-placeholder" symbol="◉" />{/snippet}
          </PhoneListRow>
          {:else}
          <button class="playlist-card" class:active={(view==="radio" && activeRadioStationId===station.id) || playingRadioStationId===station.id} class:playing={playingRadioStationId===station.id} aria-current={playingRadioStationId===station.id ? "true" : undefined} onclick={()=>{onRadioStation(station);closeDrawer();}} oncontextmenu={(event)=>{if(onRadioContext){event.preventDefault();onRadioContext(station,event);closeDrawer();}}} title={station.name}>
            <span class="playlist-glyph radio-glyph" aria-hidden="true"><StationArtwork src={stationArtworkSource(station)} onImageError={() => onStationArtworkError(station)} alt="" fallbackLabel={`${station.name} station artwork`} imageClass="radio-station-icon" placeholderClass="radio-station-placeholder" symbol="◉" /></span><span class="playlist-copy"><strong>{station.name}</strong><small>{playingRadioStationId===station.id ? (radioPaused ? "Paused · " : "Playing · ") : ""}{station.country || "Live radio"}</small></span>
          </button>
          {/if}
        {/each}
        <button class="browse-source" aria-label="Add radio station" onclick={()=>{onAddRadio();closeDrawer();}}>＋ Add station</button>
      </div>
    </details>
    {/if}
    <section class="playlist-section">
      <div class="sidebar-section-title playlist-heading" data-sidebar-actions="playlists">
        <button class="personal-playlists-toggle" type="button" aria-expanded={personalPlaylistsOpen} aria-controls="sidebar-personal-playlists"
          onclick={() => personalPlaylistsOpen = !personalPlaylistsOpen}>Playlists <span aria-hidden="true">{personalPlaylistsOpen ? "⌃" : "⌄"}</span></button>
        <button class="icon-button" aria-label="Create playlist" title="Create playlist" onclick={() => { onImport(); closeDrawer(); }}>＋</button>
      </div>
      <div id="sidebar-personal-playlists" class="playlist-list built-in-playlists" hidden={!personalPlaylistsOpen}>
        {#if matchesPlaylist(playlistNames.history, "History", "Recently played")}<button class="playlist-card" onclick={() => { onPlaylist("history"); closeDrawer(); }} oncontextmenu={(event)=>{event.preventDefault();onPlaylistContext?.("history",event);}}>
          <span class="playlist-glyph history" aria-hidden="true">◷</span>
          <span class="playlist-copy"><strong>{playlistNames.history??"History"}</strong><small>Recently played</small></span>
        </button>{/if}
        {#if matchesPlaylist(playlistNames[favoritesId], favoritesCollection?.name, playlistNames.favorites, "Liked Songs", "Favorites")}<button class="playlist-card" class:active={activeCollectionId===favoritesId || view === "favorites"} onclick={() => { onPlaylist(favoritesId); closeDrawer(); }} oncontextmenu={(event)=>{event.preventDefault();onPlaylistContext?.(favoritesId,event);}}>
          <span class="playlist-glyph liked" aria-hidden="true">♥</span>
          <span class="playlist-copy"><strong>{playlistNames[favoritesId]??favoritesCollection?.name??playlistNames.favorites??"Liked Songs"}</strong><small>{favoritesCollection ? `${favoritesCollection.trackCount} tracks` : "Your favorites"}</small></span>
        </button>{/if}
        {#if matchesPlaylist(playlistNames[downloadsId], collections.find(item=>item.id===downloadsId)?.name, "Downloads")}<button class="playlist-card" class:active={activeCollectionId===downloadsId || view === "downloads"} onclick={()=>{onPlaylist(downloadsId);closeDrawer();}} oncontextmenu={(event)=>{event.preventDefault();onPlaylistContext?.(downloadsId,event);}}><span class="playlist-glyph" aria-hidden="true">↓</span><span class="playlist-copy"><strong>{playlistNames[downloadsId]??collections.find(item=>item.id===downloadsId)?.name??"Downloads"}</strong><small>{collections.find(item=>item.id===downloadsId)?.trackCount??0} tracks</small></span>{#if activeJobs>0}<span class="jobs-count" aria-label={`${activeJobs} active download jobs`}>{activeJobs}</span>{/if}</button>{/if}
        {#each filteredPersonalCollections as collection (collection.id)}
          {#if phoneRows}
          <PhoneListRow title={collection.name} subtitle={playlistSecondary(collection.trackCount, collection.durationSeconds)} device={collection.device ?? ""} offline={collection.offline ? "Available offline" : ""} active={activeCollectionId === collection.id}
            onclick={() => { onPlaylist(collection.id); closeDrawer(); }} oncontextmenu={(event) => { if (onPlaylistContext) { event.preventDefault(); onPlaylistContext(collection.id, event); closeDrawer(); } }}>
            {#snippet art()}<PlaylistArtwork coverUrl={collection.artworkUrl} urls={playlistArtwork[collection.id] ?? []} fallback={collection.id===favoritesPlaylistId?"♥":"▤"} />{/snippet}
          </PhoneListRow>
          {:else}
          <button draggable="true" ondragstart={(event)=>dragPlaylist(event,collection.id)} class="playlist-card collection-card" class:active={activeCollectionId === collection.id} onclick={() => { onPlaylist(collection.id); closeDrawer(); }} oncontextmenu={(event) => { if (onPlaylistContext) { event.preventDefault(); onPlaylistContext(collection.id, event); closeDrawer(); } }}>
            <span class="playlist-glyph collection-glyph" class:liked={collection.id===favoritesPlaylistId} aria-hidden="true"><PlaylistArtwork coverUrl={collection.artworkUrl} urls={playlistArtwork[collection.id] ?? []} fallback={collection.id===favoritesPlaylistId?"♥":"▤"} /></span>
            <span class="playlist-copy"><strong>{collection.name}{#if notedPlaylists.has(collection.id)}<span class="playlist-note-badge" role="img" aria-label="Has a note" title="Has a note">✎</span>{/if}</strong><small>{collection.trackCount} {collection.trackCount === 1 ? "track" : "tracks"}</small></span>
          </button>
          {/if}
        {/each}
      </div>
      <PlaylistSections bind:this={playlistSections} showUnsorted={false} collapseByDefault={collapseDefaults} filterActive={Boolean(playlistFilter.trim())} {sections} {assignments} artworkById={playlistArtwork} collections={collections.filter(item=>!isTopPlaylist(item.id) && matchesPlaylist(item.name, item.ownerName, item.ownerId))} {activeCollectionId} onPlaylist={(id)=>{onPlaylist(id);closeDrawer();}} onPlaylistContext={(id,event)=>onPlaylistContext?.(id,event)} {onCreateSection} {onRenameSection} {onDeleteSection} {onMovePlaylist} {onCreatePlaylist}/>
      <div class="source-groups" aria-label="Imported playlists by source">
        {#snippet sourceGroup(source: (typeof sourceGroups)[number])}
          <details class="source-group" open={!collapseDefaults && source.count > 0}>
            <summary class={`source-heading ${source.id}`}>
              <span class={`source-mark ${source.id}`} aria-hidden="true"><ProviderLogo provider={source.id}/></span>
              <span class="source-name">{source.label}</span>
              {#if source.count}<small>{source.count}</small>{/if}
              <span class="disclosure" aria-hidden="true">⌄</span>
            </summary>
            <div class="source-playlists">
              {#each source.imports.filter(matchesImportedPlaylist) as imported (imported.id)}
                {@const collection = collections.find((item) => item.id === imported.collectionId)}
                <button draggable="true" ondragstart={(event)=>dragPlaylist(event,imported.collectionId)} class="playlist-card collection-card imported-card" class:active={activeCollectionId === imported.collectionId} onclick={() => { onPlaylist(imported.collectionId); closeDrawer(); }} oncontextmenu={(event) => { if (onPlaylistContext) { event.preventDefault(); onPlaylistContext(imported.collectionId, event); closeDrawer(); } }}>
                  <span class="playlist-glyph collection-glyph" aria-hidden="true"><PlaylistArtwork coverUrl={collection?.artworkUrl} urls={playlistArtwork[imported.collectionId] ?? []} /></span>
                  <span class="playlist-copy"><strong>{playlistTitle(playlistNames[imported.collectionId] || imported.title || collection?.name || "Imported playlist",imported.provider)}</strong><small>{collection?.trackCount ?? 0} {(collection?.trackCount ?? 0) === 1 ? "track" : "tracks"}</small></span>
                </button>
              {/each}
              {#each source.collections.filter(collection => matchesSourceCollection(collection, source.label)) as collection (collection.id)}
                <button draggable="true" ondragstart={(event)=>dragPlaylist(event,collection.id)} class="playlist-card collection-card imported-card" class:active={activeCollectionId === collection.id} onclick={() => { onPlaylist(collection.id); closeDrawer(); }} oncontextmenu={(event) => { if (onPlaylistContext) { event.preventDefault(); onPlaylistContext(collection.id, event); closeDrawer(); } }}>
                  <span class="playlist-glyph collection-glyph" aria-hidden="true"><PlaylistArtwork coverUrl={collection.artworkUrl} urls={playlistArtwork[collection.id] ?? []} /></span>
                  <span class="playlist-copy"><strong>{collection.name}{#if notedPlaylists.has(collection.id)}<span class="playlist-note-badge" role="img" aria-label="Has a note" title="Has a note">✎</span>{/if}</strong><small>{collection.trackCount} {collection.trackCount === 1 ? "track" : "tracks"}</small></span>
                </button>
              {/each}
              {#if call && (source.id === "spotify" || source.id === "youtube")}<AccountPlaylistSidebar provider={source.id} enabled={Boolean(showAccountPlaylists[source.id])} {call} importedUrls={browserImports.map(item => item.sourceUrl)} filter={playlistFilter} onOpen={(url) => {onRemotePlaylist(source.id as "spotify" | "youtube",url);closeDrawer();}} />{/if}
              {#if ["spotify","youtube"].includes(source.id)}<button class="browse-source" aria-label={`Search ${source.label} playlists`} onclick={()=>{onSource(source.id);closeDrawer();}}>Search playlists ↗</button>{/if}{#if ["beatport", "traxsource", "shazam", "lastfm", "bandcamp"].includes(source.id)}<button class="browse-source" aria-label={`Browse ${source.label} ${source.id === "bandcamp" ? "music" : "charts"}`} onclick={() => { onSource(source.id); closeDrawer(); }}>{source.id === "bandcamp" ? "Browse music" : "Browse charts"} ↗</button>{/if}
              {#if playlistFilter.trim() && source.count > 0 && !hasMatchingSourceItems(source.imports, source.collections, source.label)}<p class="source-empty">No imported playlists match this filter.</p>{:else if !playlistFilter.trim() && source.count === 0}<p class="source-empty">No playlists yet</p>{/if}
            </div>
          </details>
        {/snippet}
        {#each visibleSourceGroups as source (source.id)}{@render sourceGroup(source)}{/each}
        {#if moreSourceGroups.length}
          <details class="more-sources" open={Boolean(playlistFilter.trim())}>
            <summary class="source-heading more-sources-heading"><span class="source-name">More sources</span><small>{moreSourceGroups.length}</small><span class="disclosure" aria-hidden="true">⌄</span></summary>
            <p class="source-empty">Charts and playlists from these sources. Import a playlist or sign in under Settings → Connections to keep a source here.</p>
            {#each moreSourceGroups as source (source.id)}{@render sourceGroup(source)}{/each}
          </details>
        {/if}
      </div>
    </section>
  </div>
  {#if sidebarMenu}
    <ActionMenu label={sidebarMenuLabels[sidebarMenu.scope]} role="menu" anchor={sidebarMenu.point ?? null} anchorRect={sidebarMenu.rect ?? null} onClose={() => sidebarMenu = null}>
      {#if sidebarMenu.scope === "sidebar" || sidebarMenu.scope === "playlists"}
        <button type="button" role="menuitem" onclick={() => runSidebarAction(onImport, true)}>New playlist</button>
        <button type="button" role="menuitem" onclick={() => runSidebarAction(() => playlistSections?.beginCreateSection())}>New playlist section…</button>
      {/if}
      {#if (sidebarMenu.scope === "sidebar" || sidebarMenu.scope === "folders") && call}
        <button type="button" role="menuitem" onclick={() => runSidebarAction(() => folderTree?.addFolder(), true)}>Add or create folder…</button>
      {/if}
      {#if sidebarMenu.scope === "sidebar" || sidebarMenu.scope === "radio"}
        <button type="button" role="menuitem" onclick={() => runSidebarAction(onAddRadio, true)}>Add radio station…</button>
      {/if}
      {#if sidebarMenu.scope === "sidebar"}
        <button type="button" role="menuitem" onclick={() => runSidebarAction(collapseSidebar)}>Collapse all sidebar items</button>
      {/if}
    </ActionMenu>
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (Focusable window splitter provides keyboard resizing.) -->
  <div tabindex="0" class="sidebar-resize" role="separator" aria-label="Resize library sidebar" aria-orientation="vertical" aria-valuemin={minWidth} aria-valuemax={maxWidth} aria-valuenow={width} onpointerdown={startResize} onkeydown={(event) => { if (event.key === "ArrowLeft") { event.preventDefault(); setWidth(width - 10); } else if (event.key === "ArrowRight") { event.preventDefault(); setWidth(width + 10); } }}></div>
</aside>

<style>
  .playlist-note-badge{margin-left:5px;color:#e0a030;font-size:10px;font-weight:400}
  .library-sidebar {
    position: relative;
    grid-row: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    padding: 22px 13px 13px;
    overflow: hidden;
    background: var(--surface);
    border-right: 1px solid var(--line);
  }
  .sidebar-resize { position:absolute; z-index:3; top:0; right:-4px; width:8px; height:100%; padding:0; border:0; background:transparent; cursor:col-resize; touch-action:none; }
  .sidebar-resize:hover,.sidebar-resize:focus-visible { background:color-mix(in srgb,var(--accent) 35%,transparent); outline:0; }
  .resizing { user-select:none; }
  .library-topbar { display:flex; align-items:center; justify-content:space-between; gap:4px; margin:0 0 26px; }
  .library-brand {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width:0;
    color: var(--text);
    text-decoration: none;
    font-size: 20px;
    font-weight: 760;
    letter-spacing: -0.8px;
  }
  .header-settings { position:relative;display:grid;place-items:center;flex:none;width:34px;height:34px;padding:0;border:1px solid transparent;border-radius:8px;background:transparent;color:var(--muted);font-size:18px; }
  .settings-badge { position:absolute;top:4px;right:4px;width:8px;height:8px;border-radius:50%;background:var(--accent);box-shadow:0 0 0 2px var(--surface,transparent); }
  .header-settings:hover { background:var(--raised);color:var(--text); }
  .header-settings.active { background:var(--raised);color:var(--accent); }
  .header-settings:focus-visible { outline:2px solid var(--accent);outline-offset:2px; }
  .brand-mark {
    display: block;
    flex: none;
    width: 30px;
    height: 30px;
    object-fit: contain;
    border-radius: 7px;
  }
  .library-primary { display: grid; gap: 4px; }
  .library-primary button {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    min-height: 42px;
    padding: 0 11px;
    border: 0;
    border-radius: 8px;
    background: transparent;
    color: var(--muted);
    text-align: left;
    font-size: 13px;
    font-weight: 570;
  }
  .library-primary button:hover { background: var(--raised); color: var(--text); }
  .library-primary button.active { background: var(--raised); color: var(--accent); }
  .primary-icon { width: 20px; text-align: center; font-size: 20px; line-height: 1; }
  .library-scroll { min-height: 0; flex: 1; overflow-y: auto; overscroll-behavior: contain; scrollbar-width: thin; }
  .sidebar-tools { display:flex; align-items:flex-start; gap:5px; margin:0 0 12px; }
  .sidebar-filter-dropdown { flex:1; min-width:0; }
  .collapse-sidebar { display:grid; place-items:center; flex:none; width:34px; min-height:34px; padding:0; color:var(--muted); }
  .sidebar-filter-dropdown > summary { display:flex; align-items:center; gap:8px; padding:4px 8px; cursor:pointer; list-style:none; font-size:11px; }
  .sidebar-filter-dropdown > summary::-webkit-details-marker { display:none; }
  .sidebar-filter-dropdown > summary span:nth-child(2) { flex:1; }
  .sidebar-filter-dropdown > summary small { color:var(--accent); font-size:9px; }
  .sidebar-filter-dropdown > .playlist-filter-label { margin:7px 0 0; padding:0 2px; }
  .sidebar-section-title {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 8px;
    color: var(--muted);
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 1.25px;
    text-transform: uppercase;
  }
  .source-mark { display: grid; place-items: center; width: 19px; height: 19px; border-radius: 5px; background: var(--raised); color: var(--text); font-size: 11px; font-weight: 750; }
  .source-mark.spotify { color: #8fdf9b; }
  .source-mark.beatport { color: #d3ee75; }
  .source-mark.traxsource { color: #f5a16d; }
  .source-mark.local { color: #95bff4; }
  .playlist-section { margin-top: 27px; }
  .playlist-filter-label { display:grid; gap:4px; margin:0 0 8px; color:var(--muted); font-size:10px; }
  .playlist-filter { width:100%; min-width:0; padding:7px 9px; border:1px solid var(--line); border-radius:7px; background:var(--surface); color:var(--text); font:inherit; font-size:11px; }
  .icon-button { width: 26px; height: 26px; padding: 0; border: 0; background: transparent; color: var(--muted); font-size: 19px; line-height: 1; }
  .icon-button:hover { color: var(--accent); background: var(--raised); }
  .playlist-list { display: grid; gap: 3px; margin-top: 9px; }
  .playlist-list[hidden] { display:none; }
  .personal-playlists-toggle { display:flex; flex:1; align-items:center; gap:6px; border:0; background:none; padding:0; color:inherit; font:inherit; letter-spacing:inherit; text-transform:inherit; }
  .source-groups { display: grid; gap: 2px; margin-top: 14px; }
  .source-group { min-width: 0; }
  .source-heading { display: flex; align-items: center; gap: 9px; min-height: 36px; padding: 4px 8px; border-radius: 7px; color: var(--muted); cursor: pointer; list-style: none; }
  .source-heading::-webkit-details-marker { display: none; }
  .source-heading:hover { background: var(--raised); color: var(--text); }
  .source-name { flex: 1; font-size: 11px; font-weight: 620; }
  .source-heading small { color: var(--muted); font-size: 9px; font-variant-numeric: tabular-nums; }
  .disclosure { color: var(--muted); font-size: 14px; transition: transform 140ms ease; }
  .source-group:not([open]) .disclosure, .more-sources:not([open]) > summary .disclosure { transform: rotate(-90deg); }
  .more-sources { min-width: 0; }
  .more-sources > .source-empty { margin-left: 8px; }
  .more-sources > .source-group { padding-left: 6px; }
  .source-playlists { display: grid; gap: 2px; padding: 1px 0 5px 10px; }
  .imported-card { min-height: 38px; }
  .browse-source { background:transparent;color:var(--muted);border:0;text-align:left;padding:7px 10px;font-size:11px; }
  .browse-source:hover { color:var(--accent); }
  .source-empty { margin: 3px 8px 7px 29px; color: var(--muted); font-size: 10px; }
  .playlist-card { display: flex; align-items: center; gap: 10px; width: 100%; min-width: 0; padding: 6px 8px; border: 1px solid transparent; border-radius: 8px; background: transparent; color: var(--text); text-align: left; }
  .playlist-card:hover { background: var(--raised); }
  .playlist-card.active { border-color: color-mix(in srgb, var(--accent) 25%, transparent); background: color-mix(in srgb, var(--raised) 78%, var(--accent) 8%); }
  .playlist-card.playing { border-color: color-mix(in srgb, var(--accent) 58%, transparent); background: color-mix(in srgb, var(--raised) 68%, var(--accent) 16%); }
  .playlist-glyph { display: grid; place-items: center; flex: 0 0 34px; width: 34px; height: 34px; border-radius: 7px; background: var(--raised); color: var(--muted); font-size: 15px; }
  .playlist-glyph.liked { background: linear-gradient(145deg, #6546a6, #b8499b); color: #fff; }
  .playlist-glyph.history { background: color-mix(in srgb, var(--accent) 16%, var(--raised)); color: var(--accent); font-size: 20px; }
  .collection-glyph { color: var(--muted); }
  .radio-glyph :global(.radio-station-icon) { display:block; width:100%; height:100%; object-fit:contain; border-radius:inherit; }
  .playlist-copy { display: grid; min-width: 0; gap: 3px; }
  .playlist-copy strong { overflow: hidden; color: var(--text); font-size: 11px; font-weight: 590; text-overflow: ellipsis; white-space: nowrap; }
  .playlist-copy small { color: var(--muted); font-size: 10px; }
  .jobs-count { display: grid; place-items: center; min-width: 19px; height: 19px; margin-left: auto; padding: 0 5px; border-radius: 10px; background: color-mix(in srgb, var(--accent) 18%, var(--raised)); color: var(--accent); font-size: 10px; }
  .sidebar-scrim { display: none; }
  .rail-toggle { display:grid;place-items:center;flex:none;width:26px;height:30px;padding:0;border:1px solid var(--line);border-radius:7px;background:var(--raised);color:var(--text); }
  .library-brand > span { overflow:hidden;text-overflow:ellipsis; }
  .drawer-heading { display:none; }
  .phone-more-groups { display:none; }
  .library-sidebar.compact { width:64px;grid-row:1;grid-column:1;min-width:0;min-height:0;padding:12px 6px;overflow:visible;position:relative;z-index:10; }
  .compact .sidebar-resize { display:none; }
  .compact .library-topbar { flex-wrap:wrap;justify-content:space-between;gap:0;margin:0 0 8px; }
  .compact .library-brand { justify-content:center;flex:1;margin:0; }
  .compact .library-brand>span:last-child,.compact .nav-label { display:none; }
  .compact .brand-mark { width:26px;height:26px; }
  .compact .header-settings { width:26px;height:30px;font-size:16px; }
  .compact .rail-toggle { display:grid;place-items:center;width:48px;height:40px;margin:12px auto 0;border:1px solid var(--line);border-radius:9px;background:var(--raised);color:var(--text);font-size:19px; }
  .compact .library-primary { grid-template-columns:1fr;gap:5px; }
  .compact .library-primary button { justify-content:center;width:48px;min-height:44px;margin:auto;padding:0; }
  .compact .primary-icon { width:auto;font-size:22px; }
  .compact .library-scroll { display:none; }
  .compact .jobs-count { position:absolute;min-width:16px;height:16px;margin:-29px 0 0 26px;padding:0 3px;font-size:9px; }
  .compact .sidebar-scrim { display:block;position:fixed;inset:0 0 var(--player-height,100px) 64px;z-index:1000;width:auto;height:auto;padding:0;border:0;background:rgb(0 0 0 / 48%); }
  .compact.drawer-open .library-scroll { display:block;position:fixed;z-index:1001;top:0;bottom:var(--player-height,100px);left:64px;width:min(300px,calc(100vw - 64px));max-height:none;padding:18px 14px 12px;overflow-y:auto;overscroll-behavior:contain;background:var(--surface);border-right:1px solid var(--line);box-shadow:14px 0 34px rgb(0 0 0 / 28%); }
  .compact.drawer-open .playlist-section { margin-top:0; }
  .compact.drawer-open .library-brand { display:none; }
  .compact .drawer-heading { display:flex;align-items:center;justify-content:space-between;margin-bottom:14px;color:var(--text);font-size:13px; }
  .compact .drawer-heading button { width:30px;height:30px;border:1px solid var(--line);border-radius:7px;background:transparent;color:var(--text);font-size:20px; }
  @media (min-width: 901px) {
    .library-sidebar { width:var(--sidebar-width,200px); }
  }
  @media (min-width: 801px) and (max-width: 1099px) {
    .library-sidebar { padding: 18px 9px 10px; }
    .library-topbar { margin:0 5px 18px; }
    .library-brand { font-size: 18px; }
    .playlist-card { gap: 7px; padding: 5px 5px; }
    .playlist-glyph { flex-basis: 29px; width: 29px; height: 29px; }
    .library-primary button { gap: 8px; padding: 0 8px; }
    .source-heading { gap: 6px; padding-inline: 5px; }
    .source-playlists { padding-left: 4px; }
  }
  .compact.drawer-open .jobs-count { position:static;min-width:19px;height:19px;margin-left:auto;padding:0 5px;font-size:10px; }
</style>
