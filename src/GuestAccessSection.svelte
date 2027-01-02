<script lang="ts">
  import { approveDeletion } from "./lib/undo-removal.svelte";
  import { errorText } from "./lib/party";
  import { copyText } from "./lib/copy-text";
  import InvitationQr from "./InvitationQr.svelte";
  import SharingSheet from "./SharingSheet.svelte";
  import GuestAiPermission from "./GuestAiPermission.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import LibraryPermissions from "./LibraryPermissions.svelte";
  import PlaylistReach from "./PlaylistReach.svelte";
  import { call } from "./lib/api";
  import { shareablePlaylists } from "./lib/shareable-playlists";
  import { confirmDialog } from "./lib/confirm.svelte";
  import { tick } from "svelte";

  /** Settings → Devices and Sharing → Guests: what a guest who opens your link may do. One row per permission. */
  let { running = false, active = true, addressPending = false, firstUse = false, busy = false, showLink = $bindable(false), ensureSharing, party = $bindable(null), children }: {
    party?: import("./lib/party").PartyHostState | null; children?: import("svelte").Snippet;
    running?: boolean; active?: boolean; addressPending?: boolean; firstUse?: boolean; busy?: boolean; showLink?: boolean; ensureSharing?: (guestInvite?: boolean) => Promise<boolean>;
  } = $props();

  type Reach = { mode: "none" | "selected" | "all"; playlists: string[] };
  type LibraryAccess = import("./lib/party").PartyLibraryAccess;
  type Perms = {
    radioStations?: { mode: Reach["mode"]; stations: string[] }; connectedServices: boolean; removeSongs: boolean; guestConversions?: number; aiMatching: boolean; dailyAiRequests?: number | null;
    libraryAccess?: LibraryAccess;
    library: Reach; searchOnline: boolean; playback: "none" | "queue" | "full";
    browserPlaylists: boolean; savePlaylistsOnServer: boolean; exportPlaylists: boolean;
    editPlaylists: Reach; saveToDevice: boolean; downloadOnServer: boolean;
    spotify: "off" | "matching" | "search" | "playlists"; youtube: "off" | "playlists";
    duration: "oneHour" | "today" | "untilStopped"; requireCode: boolean; canStartParty: boolean; beats: boolean;
  };
  type Guest = { id: string; name: string; expiresAt?: number | null; lastUsedAt?: number | null; permissions: Perms | null; localOnly?: boolean };

  const minimal = (): Perms => ({
    library: { mode: "none", playlists: [] }, searchOnline: false, playback: "none",
    browserPlaylists: false, savePlaylistsOnServer: false, exportPlaylists: false,
    editPlaylists: { mode: "none", playlists: [] }, saveToDevice: false, downloadOnServer: false,
    connectedServices: true, removeSongs: false, aiMatching: true, spotify: "matching", youtube: "off", duration: "today", requireCode: false, canStartParty: false, beats: false,
  });

  /** What a new guest gets before the host saves a policy (the server applies the same default). */
  const newGuestDefault = (): Perms => ({
    ...minimal(), searchOnline: true, browserPlaylists: true, saveToDevice: true, beats: true,
    // A host older than the source controls has no media-server switches to default on.
    ...(sourceControls ? { libraryAccess: { savedLibrary: false, jellyfin: true, subsonic: true, playlists: { mode: "none" as const, playlists: [] } } } : {}),
  });
  /** Quick starting points for the defaults; the link's duration and code stay as set. */
  const presetLibrary = (): Partial<Perms> => sourceControls
    ? { libraryAccess: { savedLibrary: true, jellyfin: true, subsonic: true, playlists: { mode: "all", playlists: [] } } }
    : { library: { mode: "all", playlists: [] } };
  const presets = {
    listenOnly: (): Perms => ({ ...minimal(), beats: true, ...presetLibrary() }),
    trustedFriend: (): Perms => ({
      ...minimal(), radioStations: {mode:"all",stations:[]}, searchOnline: true, browserPlaylists: true, savePlaylistsOnServer: true, canStartParty: true, saveToDevice: true, beats: true,
      ...presetLibrary(),
    }),
  };

  let conversionMax = $state(2);
  let sourceControls = $state(false);
  let policy = $state<Perms | null>(null);
  let guests = $state<Guest[]>([]);
  let playlists = $state<{ id: string; name: string }[]>([]);
  let favorites = $state<string[]>([]);
  type StationChoice = { id: string; name: string; shareable?: boolean };
  let stations = $state<StationChoice[]>();
  let stationLoadError = $state("");
  let stationLoadAttempt = $state(0);
  let playlistsLoaded = $state(false);
  let open = $state<string | null>(null);
  let error = $state("");
  let loaded = $state(false);
  let saving = $state(false);
  let link = $state<string | null>(null);
  let qrSvg = $state<string | null>(null);
  let lanLink = $state<string | null>(null);
  let lanQr = $state<string | null>(null);
  let copiedLan = $state(false);
  let admission = $state<{ expiresAt: number | null; code: string | null } | null>(null);
  let resumeAfterRestart = $state<boolean | undefined>(undefined);
  /** The stored defaults as the server has them (null: none saved), for saving a switch beside them. */
  let storedPolicy: Perms | null = null;
  let copied = $state(false);
  let permissionsOpen = $state(false);
  let editingParty = $state(false);
  let runningId = $state<string | undefined>();
  function selectParty(id?: string) {
    if (partyDirty || defaultsChanged || saving) return;
    runningId = id;
    editingParty = true;
  }
  let partyDirty = $state(false);
  $effect(() => {
    if (runningId && party && (!party.active || party.partyId !== runningId)) {
      partyDirty = false;
      runningId = undefined;
    }
  });
  const saved = $derived(policy ?? newGuestDefault());
  // Project old scopes for display only. Editing a source or playlist scope
  // opts this policy into the new representation. No legacy grant implies a server grant.
  function accessFor(p: Perms): LibraryAccess {
    return p.libraryAccess ?? {
      savedLibrary: p.library.mode === "all", jellyfin: false, subsonic: false, playlists: p.library,
    };
  }
  const selectedScope = $derived((saved.libraryAccess?.playlists ?? saved.library).mode === "selected");
  function librarySummary(p: Perms): string {
    const access = accessFor(p);
    const scope = access.playlists;
    const list = scope.mode === "selected"
      ? scope.playlists.length === 1
        ? playlists.find((entry) => entry.id === scope.playlists[0])?.name ?? "Selected playlist"
        : scope.playlists.length + " playlists"
      : scope.mode === "all" ? "All playlists" : false;
    if (!sourceControls) return scope.mode === "all" ? "All music" : list || "Off";
    return enabled([access.savedLibrary && "Saved music", access.jellyfin && "Jellyfin", access.subsonic && "Subsonic", list]);
  }
  const libraryLabel = $derived(librarySummary(saved));

  function closePermissions() {
    custom = false;
    runningId = undefined;
    partyDirty = false;
    editingParty = false;
    permissionsOpen = false;
    open = null;
    defaultsChanged = false;
    defaultsDraft = { ...saved };
  }

  let revision = 0;
  let opening = $state(false);
  // Why the last read failed, and whether this device is simply not allowed to manage guests
  // (a control-tier device, or a server with remote management off). That is a state, not an error.
  let loadFailure = $state("");
  const loadMessage = $derived(loadFailure
    ? `Could not load guest permissions: ${loadFailure}${/[.!?]$/.test(loadFailure) ? "" : "."}`
    : "Guest permissions are unavailable.");
  let notAllowed = $state<string | null>(null);
  const DENIED = /NOT_ALLOWED_FOR_THIS_DEVICE|TOKEN_SCOPE_DENIED|REMOTE_FORBIDDEN|PERMISSION_DENIED/;
  let latestRead: Promise<boolean> = Promise.resolve(false);
  /** Read the guest settings. A read overtaken by a newer one reports that newer read's outcome, never a false failure. */
  function refresh(): Promise<boolean> {
    const request = ++revision;
    const read = readGuestAccess(request);
    latestRead = read;
    return read.then((ok) => (request === revision ? ok : latestRead));
  }
  async function readGuestAccess(request: number): Promise<boolean> {
    try {
      const reply = await call<{
        conversionMax?: number; libraryAccessVersion?: number; policy: Perms | null; guests: Guest[]; link: string | null; qrSvg: string | null;
        lanGuestLink?: string | null; lanGuestQrSvg?: string | null;
        admission: { expiresAt: number | null; code: string | null } | null;
        resumeAfterRestart?: boolean;
      }>("get_guest_access", {});
      if (request !== revision) return false;
      if (!reply || !("policy" in reply)) { loaded = false; loadFailure = "the server's reply had no guest policy"; return false; }
      notAllowed = null;
      loadFailure = "";
      conversionMax = reply.conversionMax ?? 2;
      sourceControls = typeof reply.libraryAccessVersion === "number" && reply.libraryAccessVersion >= 1;
      policy = reply.policy ? { ...minimal(), ...reply.policy } : null;
      resumeAfterRestart = typeof reply.resumeAfterRestart === "boolean" ? reply.resumeAfterRestart : undefined;
      storedPolicy = reply.policy;
      if (!defaultsChanged) {
        defaultsDraft = policy ? { ...minimal(), ...policy } : newGuestDefault();
      }
      guests = reply.guests ?? [];
      link = reply.link ?? null;
      qrSvg = reply.qrSvg ?? null;
      lanLink = reply.lanGuestLink ?? null;
      lanQr = reply.lanGuestQrSvg ?? null;
      admission = reply.admission ?? null;
      loaded = true;
      return true;
    } catch (failure) {
      if (request === revision) {
        loaded = false;
        const code = (failure as { code?: string } | null)?.code ?? "";
        const text = errorText(failure, "").trim();
        loadFailure = text || "the server did not answer";
        // Only the server's own reason ("remote manage is off") adds anything; a paired device without manage
        // rights gets the plain sentence.
        notAllowed = DENIED.test(code) ? (code === "REMOTE_FORBIDDEN" ? text : "") : null;
      }
      return false;
    }
  }
  $effect(() => {
    if (!active) return;
    void refresh();
    if (!running) { admission = null; return; }
    const timer = setInterval(() => { if (!opening && !saving) void refresh(); }, 5000);
    return () => clearInterval(timer);
  });
  $effect(() => {
    if (!active || (!permissionsOpen && !(loaded && selectedScope))) return;
    let cancelled = false;
    void shareablePlaylists(call, (ids) => { if (!cancelled) favorites = ids; }).then((all) => {
      if (cancelled || !all) return;
      playlists = all;
      playlistsLoaded = true;
    }).catch(() => {});
    return () => { cancelled = true; };
  });
  $effect(() => {
    if (!active || !loaded || !permissionsOpen || editingParty || notAllowed !== null) return;
    stationLoadAttempt;
    stations = undefined;
    stationLoadError = "";
    let cancelled = false;
    void call<{ stations?: StationChoice[]; shareability?: boolean }>("list_radio_stations", { includeShareability: true })
      .catch(async (failure: unknown) => {
        // Older hosts may reject the optional argument. Use the same list the picker used before.
        const code = (failure as { code?: string } | null)?.code;
        if (cancelled || (code !== "INVALID_ARGUMENT" && !String(failure).startsWith("INVALID_ARGUMENT"))) throw failure;
        return { stations: await call<StationChoice[]>("get_radio_stations"), shareability: false };
      })
      .then(reply => {
        if (cancelled) return;
        if (!Array.isArray(reply?.stations)) throw new Error("Invalid station list");
        stations = reply.stations.map(({ id, name, shareable }) => ({
          id, name, shareable: reply.shareability === true ? shareable : undefined,
        }));
      })
      .catch(() => {
        if (!cancelled) stationLoadError = "Could not check which stations can be shared.";
      });
    return () => { cancelled = true; };
  });
  let defaultsDraft = $state(minimal());
  function matchesPreset(preset: Perms) {
    // Link expiry and code are independent of the preset. Compare grants,
    // including each source, without relying on key order in saved JSON.
    const { duration, requireCode, library, libraryAccess, editPlaylists, radioStations, ...flags } = preset;
    const access = accessFor(defaultsDraft);
    return (Object.keys(flags) as (keyof typeof flags)[]).every(key => defaultsDraft[key] === flags[key])
      && (defaultsDraft.radioStations?.mode ?? "none") === (radioStations?.mode ?? "none")
      && defaultsDraft.editPlaylists.mode === editPlaylists.mode
      && (!sourceControls ? defaultsDraft.library.mode === library.mode
        : access.savedLibrary === libraryAccess?.savedLibrary && access.jellyfin === libraryAccess?.jellyfin
        && access.subsonic === libraryAccess?.subsonic && access.playlists.mode === libraryAccess?.playlists.mode);
  }
  const counts = $derived([1,2,4,8].filter(n => n <= conversionMax));
  let manual = $state(false);
  const count = $derived(defaultsDraft.guestConversions ?? 2);
  const countChoice = $derived(manual || !counts.includes(count) ? "custom" : count);
  function setCount(n:number) {
    defaultsDraft = {...defaultsDraft, guestConversions:n};
    defaultsChanged = true;
  }
  const limits = [10, 25, 50, 100];
  const options = [{ value: "none", label: "No limit" }, ...limits.map(value => ({ value, label: String(value) })), { value: "custom", label: "Custom…" }];
  let custom = $state(false);
  let amount = $state<HTMLInputElement>();
  const maximum = $derived(defaultsDraft.dailyAiRequests);
  const limitChoice = $derived(custom ? "custom" : maximum == null ? "none" : limits.includes(maximum) ? maximum : "custom");
  function setLimit(value: number | null) {
    defaultsDraft = { ...defaultsDraft, dailyAiRequests: value };
    defaultsChanged = true;
  }
  async function chooseLimit(value: string) {
    custom = value === "custom";
    if (!custom) return setLimit(value === "none" ? null : Number(value));
    await tick();
    amount?.focus();
    amount?.select();
  }

  let defaultsChanged = $state(false);
  const duration = (p: Perms) => p.duration === "oneHour" ? "1 hour" : p.duration === "untilStopped" ? "Until stopped" : "Today";
  const reachLabel = (r: Reach) => r.mode === "selected" ? r.playlists.length + " selected" : r.mode === "all" ? "All" : "Off";
  const enabled = (labels: (string | false)[]) => labels.filter(Boolean).join(" · ") || "Off";

  // The visibility request can finish before TLS. Reuse the parent’s existing
  // readiness updates and cancel the queued invitation when the sheet closes.
  let waitingForAddress = $state(false);
  $effect(() => {
    if (!waitingForAddress) return;
    if (!showLink || !active || !running) { waitingForAddress = false; return; }
    if ((addressPending && !lanLink) || opening || busy || saving) return;
    waitingForAddress = false;
    void invite();
  });

  // Only the explicit invitation action may admit guests. Opening Settings,
  // re-reading the link or resuming the app must never restart admission.
  async function invite() {
    if (opening || busy || saving) return;
    opening = true;
    copied = false;
    copiedLan = false;
    error = "";
    try {
      if (!running && !(await ensureSharing?.(true))) return;
      await tick();
      if (!active) return;
      showLink = true;
      if (addressPending && !lanLink) { waitingForAddress = true; return; }
      if (!(await refresh())) {
        error = loadMessage;
        return;
      }
      if (!active || !showLink) return;
      if (!running) { error = "Could not start guest access: network visibility is off."; return; }
      if (admission) return;
      if (!link && !lanLink) {
        error = "No guest address is available. Check the network in This device → Manage.";
        return;
      }
      await save(null, { ...saved, playback: "none" }, "start");
    } finally { opening = false; }
  }

  async function copyLink(local = false): Promise<void> {
    const address = local ? lanLink : link;
    if (!address) return;
    try {
      await copyText(address);
      if (local) copiedLan = true;
      else copied = true;
    } catch { error = "Copy the guest link from the address shown."; }
  }

  async function save(guestId: string | null, permissions: Perms, changeAdmission?: "start" | "stop"): Promise<boolean> {
    if (saving) return false;
    saving = true;
    error = "";
    try {
      if (permissions.libraryAccess) {
        // Older readers must never interpret an explicit, narrower grant as "all".
        permissions = { ...permissions, library: { mode: "none", playlists: [] } };
      }
      await call("set_guest_access", guestId ? { guestId, permissions } : {
        permissions, ...(changeAdmission ? { admission: changeAdmission } : {}),
      });
      await refresh();
      return true;
    } catch (failure) { error = errorText(failure, "Could not save guest access."); return false; }
    finally { saving = false; }
  }
  async function act(tool: string, args: Record<string, unknown>, message: string): Promise<void> {
    error = "";
    try { await call(tool, args); await refresh(); } catch (failure) { error = errorText(failure, message); }
  }
  const change = (target: Perms, patch: Partial<Perms>) => ({ ...target, ...patch });
</script>

{#snippet editor(p: Perms, guestId: string | null, onChange?: (next: Perms) => void)}
  {@const put = (patch: Partial<Perms>) => {
    if (guestId) void save(guestId, change(p, patch));
    else if (onChange) onChange(change(p, patch));
  }}
  {@const radio = p.radioStations ?? {mode:"none" as const, stations:[]}}
  {@const access = accessFor(p)}
  {@const updateAccess = (patch: Partial<LibraryAccess>) => put({
    libraryAccess: { ...access, ...patch }, library: { mode: "none", playlists: [] },
  })}
  {#snippet flag(label: string, key: keyof Perms)}
    <label><span>{label}</span>
      <input id={guestId ? undefined : key === "removeSongs" ? "guest-remove-songs" : key === "connectedServices" ? "guest-connected-services" : undefined} type="checkbox" checked={Boolean(p[key])} onchange={(e) => put({ [key]: e.currentTarget.checked } as Partial<Perms>)} /></label>
  {/snippet}
  <fieldset disabled={saving || busy}>
    <details class="permission-group">
      <summary><span>Library and search<small>{sourceControls ? librarySummary(p) : reachLabel(p.library)} · Online search {p.searchOnline ? "on" : "off"}</small></span></summary>
      {#if sourceControls}
        <LibraryPermissions {favorites} {access} {playlists} loaded={playlistsLoaded} update={updateAccess} />
      {:else}
        <PlaylistReach {favorites} label="Your library" scope={p.library} {playlists} loaded={playlistsLoaded} onUpdate={(library) => put({ library })} />
      {/if}
      {@render flag("Search online", "searchOnline")}
    </details>
      {#if guestId && p.playback !== "none"}
        <h4>Playback</h4>
        <button type="button" class="danger" onclick={() => put({ playback: "none" })}>Remove host playback access</button>
      {/if}
    <PlaylistReach id={guestId ? undefined : "guest-radio-stations"} stations label="Your radio stations" scope={{ mode:radio.mode, playlists:radio.stations }} playlists={stations ?? []} loaded={!!stations}
      loadError={stationLoadError} onRetry={() => stationLoadAttempt++}
      onUpdate={({mode, playlists}) => put({radioStations:{mode,stations:playlists}})} />
    <p class="settings-group-hint">Guests can play verified built-in and Radio Browser streams. Custom, changed, private and signed links are hidden. Redirects won’t play.</p>
    <details class="permission-group">
      <summary><span>Party<small>{p.canStartParty ? "Can start a Party" : "Can’t start a Party"}</small></span></summary>
      {@render flag("Can start a Party", "canStartParty")}
        <p class="settings-group-hint">Uses your saved Party permissions, including Party library access. Only you can change them.</p>
    </details>
    <details class="permission-group">
      <summary><span>Playlists<small>{enabled([p.browserPlaylists && "Browser", p.savePlaylistsOnServer && "Save on server", p.exportPlaylists && "Export", p.editPlaylists.mode !== "none" && "Edit · " + reachLabel(p.editPlaylists)])}</small></span></summary>
      {@render flag("Own playlists in their browser", "browserPlaylists")}
      {@render flag("Save their playlists on your server", "savePlaylistsOnServer")}
      {@render flag("Export playlists", "exportPlaylists")}
      <PlaylistReach {favorites} label="Edit your playlists" scope={p.editPlaylists} {playlists} loaded={playlistsLoaded} onUpdate={(editPlaylists) => put({ editPlaylists })} />
      {@render flag("Remove songs", "removeSongs")}
      <p class="settings-group-hint">Only from playlists they can see and edit. Files and library songs stay.</p>
    </details>
    <details class="permission-group">
      <summary><span>Downloads<small>{enabled([p.saveToDevice && "Their device", p.downloadOnServer && "Your server"])}</small></span></summary>
      {@render flag("Save songs to their device", "saveToDevice")}
      {@render flag("Download on your server", "downloadOnServer")}
    </details>
    <details class="permission-group">
      <summary><span>Your sign-ins<small>Spotify · {({ off: "Off", matching: "Matching", search: "Search", playlists: "Playlists" })[p.spotify]} / YouTube · {p.youtube === "off" ? "Off" : "Playlists"}</small></span></summary>
      {@render flag("Use your connected services for better matching", "connectedServices")}
      <p class="settings-group-hint">Sends searches and song details to Discogs and Last.fm. Choose Spotify access below.</p>
      {#if p.spotify !== "off" || p.youtube !== "off"}
        <p class="settings-group-hint">Guests can use what you allow. They never receive your credentials.</p>
      {/if}
      <label><span>Your Spotify account</span>
        <SettingChoice label="Your Spotify account" value={p.spotify} options={[{ value: "off", label: "Off" }, { value: "matching", label: "Matching and metadata" }, { value: "search", label: "Also Spotify search" }, { value: "playlists", label: "Also my Spotify playlists" }]} onchange={value => put({ spotify: value as Perms["spotify"] })} /></label>
      <label><span>Your YouTube account</span>
        <SettingChoice label="Your YouTube account" value={p.youtube} options={[{ value: "off", label: "Off" }, { value: "playlists", label: "Also my YouTube playlists" }]} onchange={value => put({ youtube: value as Perms["youtube"] })} /></label>
    </details>
    <div class="permission-group">
      <GuestAiPermission checked={p.aiMatching} onchange={(aiMatching) => put({ aiMatching })} />
      {#if !guestId}
        <div class="setting-row">
          <span>Most AI requests a day</span>
          <SettingChoice id="guest-ai-limit" label="Most AI requests a day" value={limitChoice} {options} onchange={chooseLimit} />
          {#if limitChoice === "custom"}
            <input bind:this={amount} aria-label="Most AI requests a day" type="number" min="1" max="4294967295" step="1" inputmode="numeric" value={maximum ?? ""}
              onchange={(e) => {
                const field = e.currentTarget;
                if (field.value && field.reportValidity()) setLimit(field.valueAsNumber);
                else field.value = String(maximum ?? "");
              }} />
          {/if}
        </div>
        <p class="settings-group-hint">All guests share this limit, including party guests. It resets at midnight UTC.</p>
        <div class="setting-row">
          <span>Songs converted at once for guests</span>
          <SettingChoice id="guest-conversions" label="Songs converted at once for guests" value={countChoice}
            options={[...counts.map(value => ({ value, label:String(value) })), {value:"custom",label:"Custom…"}]}
            onchange={(value) => { manual = value === "custom"; if (!manual) setCount(Number(value)); }} />
          {#if countChoice === "custom"}
            <input aria-label="Songs converted at once for guests" type="number" min="1" max={conversionMax} step="1" inputmode="numeric" value={count}
              onchange={({currentTarget: field}) => {
                if (field.value && field.reportValidity()) setCount(field.valueAsNumber);
                else field.value = String(count);
              }} />
          {/if}
        </div>
        <p class="settings-group-hint">More conversions use more processor power. One song per guest, up to {conversionMax} guests.</p>
      {/if}
    </div>
    <div class="permission-group beats-row">
      {@render flag("Beats and visualizations", "beats")}
      <p class="settings-group-hint">Beat effects and BPM for songs they play in their browser. Your server analyses one guest song at a time.</p>
    </div>
  </fieldset>
{/snippet}
<div class="sharing-title">
  <small class:online={running && !!admission}>Guest access {running && admission ? "on" : "off"}</small>
  {#if party}<small class:online={party.active}>Party {party.active ? "on" : "off"}</small>{/if}
</div>
<p class="settings-group-hint" id="guest-invite-hint">
  {#if firstUse}
    Guest QR &amp; link starts sharing on your network. Only paired devices or invited guests can connect.
  {:else}
    Guests listen on their own devices.
  {/if}
</p>
<small class="guest-summary" hidden={notAllowed !== null}>
  {#if loaded}
    Library · {libraryLabel}<br />
    Playback here · Off / Search · {saved.searchOnline ? "On" : "Off"}<br />
    {admission ? (admission.expiresAt ? "Until " + new Date(admission.expiresAt * 1000).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }) : "Until stopped") : duration(saved)} · {saved.requireCode ? "Code required" : "No code"}{saved.canStartParty ? " · Can start a Party" : ""}
  {:else}
    {running ? "Guest permissions unavailable" : "Guest access off"}
  {/if}
</small>
{#if notAllowed !== null}
  <p class="settings-group-hint" role="status" data-testid="guest-read-only">Guest access can only be changed on the server itself, or from a device it lets manage it. {notAllowed}</p>
{:else}
<div class="sharing-actions">
  <button type="button" class="primary" data-testid="guest-start" aria-describedby="guest-invite-hint" disabled={busy || opening || saving} onclick={() => void invite()}>Guest QR &amp; link</button>
</div>
{#if resumeAfterRestart !== undefined}
  <label class="guest-resume" id="guest-resume"><span>Keep guest access open after restart</span><input type="checkbox" data-testid="guest-resume" aria-describedby="guest-resume-hint" checked={resumeAfterRestart} disabled={saving || busy} onchange={(e) => {
    const next = e.currentTarget.checked;
    resumeAfterRestart = next;
    void act("set_guest_access", { permissions: storedPolicy, resumeAfterRestart: next }, "Could not save guest access.");
  }} /></label>
  <p class="settings-group-hint" id="guest-resume-hint">The same address and code work again after a restart. The address can change if the router gives this computer another one.{resumeAfterRestart && saved.duration !== "untilStopped" ? ` “${duration(saved)}” still ends on time: once it is over, a restart leaves guest access closed.` : ""}</p>
{/if}
{/if}
{@render children?.()}
{#if notAllowed === null || party}
  <div class="sharing-actions">
    <button type="button" class="secondary" id="guest-permissions" data-testid="guest-permissions" disabled={opening} onclick={() => {
      error = "";
      permissionsOpen = true;
      if (notAllowed !== null) selectParty();
    }}>Permissions</button>
  </div>
{/if}
{#if permissionsOpen}
  {#snippet guestFooter()}
    {#if admission && defaultsChanged}
      <small>Current guests keep their access. The link keeps its deadline.{defaultsDraft.requireCode !== saved.requireCode ? " The code setting changes immediately." : ""}</small>
    {/if}
    <button type="button" class="secondary" onclick={closePermissions}>Cancel</button>
    <button type="button" class="primary" data-testid="guest-defaults-save" disabled={saving || busy || !defaultsChanged} onclick={async () => {
      if (await save(null, { ...defaultsDraft, playback: "none" })) closePermissions();
    }}>Save</button>
  {/snippet}
  <!-- The Party tab has its own buttons. -->
  <SharingSheet title="Guests & parties" dirty={partyDirty || defaultsChanged} footer={loaded && !editingParty && notAllowed === null ? guestFooter : undefined} onclose={closePermissions}>
  {#if party}
    <div class="permission-tabs" role="group" aria-label="Permissions for">
      {#if notAllowed === null}<button type="button" aria-pressed={!editingParty} disabled={saving || partyDirty} onclick={() => { editingParty = false; runningId = undefined; }}>Guests</button>{/if}
      <button type="button" id="party-permissions-tab" aria-pressed={editingParty && !runningId} disabled={saving || defaultsChanged || partyDirty} onclick={() => selectParty()}>{party.defaults ? "Party defaults" : "Party"}</button>
      {#if party.active && party.defaults && party.partyId}
        <button type="button" aria-pressed={!!runningId} disabled={saving || defaultsChanged || partyDirty} onclick={() => selectParty(party?.partyId)}>Running party</button>
      {/if}
    </div>
  {/if}
  {#if editingParty}
    {#if party?.settings && (!runningId || (party.active && party.partyId === runningId))}
      {#key runningId}
        <PartyPanel party={!runningId && party.defaults ? { active: false, settings: party.defaults } : party}
          scope={runningId ? { partyId: runningId } : party.defaults ? { defaultsOnly: true } : undefined}
          {playlists} {favorites} {playlistsLoaded} bind:dirty={partyDirty} onchange={(next) => party = next} onclose={closePermissions} />
      {/key}
    {:else}
      <p role="status">Party permissions are unavailable.</p>
    {/if}
  {:else if notAllowed === null}
  {#if loaded}
  <div class="guest-access" data-testid="guest-access">
    <p class="settings-group-hint">Guest access {admission ? "on" : "off"} · Defaults apply to new guests.</p>
    <div data-testid="guest-defaults">
      <div class="guest-presets" role="group" aria-label="Quick presets">
        <button type="button" class="secondary" data-testid="guest-preset-listen" aria-pressed={matchesPreset(presets.listenOnly())} disabled={saving || busy} onclick={() => { defaultsDraft = { ...presets.listenOnly(), duration: defaultsDraft.duration, requireCode: defaultsDraft.requireCode, dailyAiRequests: maximum, guestConversions: defaultsDraft.guestConversions }; defaultsChanged = true; }}>Listen only</button>
        <small>Guests can listen to saved music, server libraries and playlists without downloading.</small>
        <button type="button" class="secondary" data-testid="guest-preset-friend" aria-pressed={matchesPreset(presets.trustedFriend())} disabled={saving || busy} onclick={() => { defaultsDraft = { ...presets.trustedFriend(), duration: defaultsDraft.duration, requireCode: defaultsDraft.requireCode, dailyAiRequests: maximum, guestConversions: defaultsDraft.guestConversions }; defaultsChanged = true; }}>Downloads, playlists and parties</button>
        <small>Guests can also listen to your stations, download songs, search online, save playlists on your server and start a party.</small>
      </div>
      <fieldset disabled={saving || busy}>
        <details class="permission-group">
          <summary><span>Guest link<small>{duration(defaultsDraft)} · {defaultsDraft.requireCode ? "Code required" : "No code"}</small></span></summary>
          <label><span>Link duration</span>
            <SettingChoice label="Link duration" value={defaultsDraft.duration} options={[{ value: "oneHour", label: "1 hour" }, { value: "today", label: "Today" }, { value: "untilStopped", label: "Until I stop it" }]} onchange={value => { defaultsDraft = change(defaultsDraft, { duration: value as Perms["duration"] }); defaultsChanged = true; }} />
          </label>
          <label><span>Require a code</span><input type="checkbox" checked={defaultsDraft.requireCode} onchange={(e) => {
            defaultsDraft = change(defaultsDraft, { requireCode: e.currentTarget.checked });
            defaultsChanged = true;
          }} /></label>
        </details>
      </fieldset>
      {@render editor(defaultsDraft, null, (next) => { defaultsDraft = next; defaultsChanged = true; })}
    </div>
    {#if guests.length}
      <details class="permission-group"><summary><span>Connected guests<small>{guests.length} · Changes apply immediately</small></span></summary>
      <ul class="guest-list" data-testid="guest-list">
        {#each guests as guest (guest.id)}
          <li>
            <div class="setting-row">
              <span>{guest.name}{guest.expiresAt ? ` · until ${new Date(guest.expiresAt * 1000).toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" })}` : ""}{guest.permissions?.canStartParty ? " · Can start a party" : ""}</span>
              <span class="guest-actions">
                <button type="button" class="secondary" data-testid="guest-edit" aria-expanded={open === guest.id} onclick={() => (open = open === guest.id ? null : guest.id)}>What they can do</button>
                {#if !guest.localOnly}<button type="button" class="secondary" data-testid="guest-keep" disabled={busy} onclick={async () => {
                  if (await confirmDialog(`Give ${guest.name} lasting access as one of your devices?`, { title: "Give lasting access", confirmLabel: "Give access" })) {
                    void act("give_guest_lasting_access", { guestId: guest.id, name: `Guest device ${guest.id.slice(0, 8)}` }, "Could not give lasting access.");
                  }
                }}>Give lasting access</button>{/if}
                <button type="button" class="danger" data-testid="guest-remove" disabled={busy} onclick={async () => {
                  if (await confirmDialog("Their access stops at once. To let them back in, share a new link.", { title: `Remove ${guest.name}?`, confirmLabel: "Remove", danger: true })) {
                    void approveDeletion({ tools: ["revoke_paired_device"], target: guest.id }, () => act("revoke_paired_device", { deviceId: guest.id }, "Could not remove the guest."));
                  }
                }}>Remove</button>
              </span>
            </div>
            {#if open === guest.id}{@render editor({ ...minimal(), ...guest.permissions }, guest.id)}{/if}
          </li>
        {/each}
      </ul></details>
    {/if}
    {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  </div>
  {:else}
    <p class="settings-group-hint">{loadMessage}</p>
    <button type="button" class="secondary" onclick={() => void refresh()}>Try again</button>
  {/if}
  {/if}
  </SharingSheet>
{/if}
{#if showLink}
  <SharingSheet title="Guest QR & link" titleId="guest-link-title" onclose={() => (showLink = false)}>
    <div class="guest-link">
      {#if opening || waitingForAddress}
        <p role="status">Preparing guest link…</p>
      {:else if loaded && running && (link || lanLink)}
        {#if link}
          {#if qrSvg}<InvitationQr compact svg={qrSvg} />{/if}
          <a href={link} target="_blank" rel="noreferrer">{link}</a>
          <button type="button" class="primary" onclick={() => void copyLink()}>{copied ? "Copied" : "Copy link"}</button>
        {/if}
        {#if lanLink}
          <details open={!link}>
            <summary>Same local network</summary>
            <p>No hostname or certificate needed. This link uses unencrypted HTTP.</p>
            {#if lanQr}<InvitationQr compact svg={lanQr} />{/if}
            <a href={lanLink} target="_blank" rel="noreferrer">{lanLink}</a>
            <button type="button" class="secondary" onclick={() => void copyLink(true)}>{copiedLan ? "Copied" : "Copy local link"}</button>
          </details>
        {/if}
        {#if admission}
          {#if admission.code}<p>Guest code <strong>{admission.code}</strong></p>{/if}
          <small>{admission.expiresAt ? `Guests can join until ${new Date(admission.expiresAt * 1000).toLocaleString()}.` : "Guests can join until you stop sharing."}</small>
          <small>Library · {libraryLabel} / Search · {saved.searchOnline ? "On" : "Off"}{saved.canStartParty ? " · Can start a Party" : ""}</small>
        {:else}
          <p>Access is off. The same link works next time.</p>
        {/if}
      {:else if !error}
        <p>No guest address is available. Check the network in This device → Manage.</p>
      {/if}
      {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
    </div>
    {#snippet footer()}
      {#if !opening && !waitingForAddress && admission}
        <button type="button" class="danger" disabled={busy || saving} onclick={() => void save(null, saved, "stop")}>Stop guest access</button>
      {:else if !opening && !waitingForAddress && running}
        <button type="button" class="primary" disabled={busy || saving} onclick={() => void invite()}>{link || lanLink ? "Allow guests" : "Try again"}</button>
      {/if}
      <button type="button" class="secondary" onclick={() => (showLink = false)}>Done</button>
    {/snippet}
  </SharingSheet>
{/if}

<style>
  .guest-presets { display: grid; gap: 6px; margin-bottom: 12px; grid-template-columns: minmax(0, 1fr); }
  .guest-presets button { justify-self: start; white-space: normal; max-width: 100%; overflow-wrap: anywhere; }
  .guest-presets p, .guest-presets small { margin: 0 0 6px; color: var(--muted); }
  .guest-presets button[aria-pressed="true"] { border-color: var(--accent); }
  .permission-tabs { display: flex; flex-wrap: wrap; gap: .5rem; }
  .permission-tabs button { flex: 1; min-height: 44px; }
  .permission-tabs [aria-pressed="true"] { color: var(--accent); border-color: currentColor; }
  .guest-resume { display: flex; align-items: center; justify-content: space-between; gap: 0.6rem; min-height: 44px; margin: 0; }
  .guest-resume input { flex: none; accent-color: var(--accent); }
  fieldset { border: 0; margin: 0; padding: 0; min-width: 0; }
  .beats-row > label { margin-top: 0.6rem; }
  .guest-link { display: flex; flex-direction: column; align-items: center; gap: 0.7rem; text-align: center; }
  .guest-link a { overflow-wrap: anywhere; }

  .sharing-title small { color: var(--muted); }
  .sharing-title small.online { color: var(--accent); }
  .guest-summary { color: var(--muted); overflow-wrap: anywhere; }
  .guest-access { display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.4rem; }
  .guest-actions { display: inline-flex; flex-wrap: wrap; gap: 0.4rem; justify-content: flex-end; }
</style>
