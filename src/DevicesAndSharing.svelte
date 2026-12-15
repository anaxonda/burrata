<script lang="ts">
  import { dismissWhile } from "./lib/dismiss";
  import { call, capabilities } from "./lib/api";
  import type { PairingPayload, RemoteStatus } from "./lib/remote-server";
  import { linkCall, downloadLink, preferredDestination, rememberDestination } from "./lib/download-link.svelte";
  import { transport } from "./lib/transport";
  import { inAndroidApp, connectRemote, scanAvailable, scanPairingQr } from "./lib/android-app";
  import { requestBatteryExemptionIfNeeded } from "./lib/android-folder";
  import { PORT_CHOICES, plainHttpLine, shareStatusLine, type ShareStatus } from "./lib/network-share";
  import { categoriesLabel, outcomeLabel, suggestedHub, type DeviceSyncStatus } from "./lib/device-sync";
  import { buildDeviceRows, deviceKeys, serverRows, type DeviceRow, type LinkedServer } from "./lib/devices";
  import type { PartyHostState } from "./lib/party";
  import PairCodeField from "./PairCodeField.svelte";
  import ShareQrView from "./ShareQrView.svelte";
  import PartySection from "./PartySection.svelte";
  import PartyPanel from "./PartyPanel.svelte";
  import ServerVisibility from "./ServerVisibility.svelte";
  import DeviceAccess from "./DeviceAccess.svelte";
  import GuestAccessSection from "./GuestAccessSection.svelte";

  /** Settings → Devices & Sharing: linked devices, guest invitations, and network controls. */
  let { active = true, intervalMs = 3000, guestLinkOpen = $bindable(false) }: { active?: boolean; intervalMs?: number; guestLinkOpen?: boolean } = $props();
  let documentVisible = $state(typeof document !== "undefined" && document.visibilityState !== "hidden");
  const shouldPoll = $derived(active && documentVisible);

  let status = $state<ShareStatus>({ running: false });
  let sync = $state<DeviceSyncStatus | null>(null);
  const providerNames: Record<string, string> = {
    jellyfin: "Jellyfin", navidrome: "Navidrome", spotify: "Spotify", youtube: "YouTube",
    slskd: "Soulseek", discogs: "Discogs", lastfm: "Last.fm", acoustid: "AcoustID", lidarr: "Lidarr",
  };
  const receiving = $derived(sync?.connectionProviders ?? (sync?.hub ? [] : Object.keys(providerNames)));
  function receiveProvider(provider: string, enabled: boolean) {
    const providers = new Set(receiving);
    if (enabled) providers.add(provider);
    else providers.delete(provider);
    return run("start_device_sync", { action: "useConnections", providers: [...providers] }, "Could not update sign-ins.");
  }
  let busy = $state(false);
  let error = $state("");
  let confirming = $state(false);
  let adding = $state(false);
  let party = $state<PartyHostState | null>(null);
  let choice = $state<string>("auto");
  let custom = $state(8787);
  let menu = $state<string | null>(null);
  let renaming = $state<{ key: string; value: string } | null>(null);
  let removing = $state<string | null>(null);
  let codes = $state<Record<string, string>>({});
  /** Devices known when the Add panel opened: a new one afterwards gets the short question. */
  let known = $state<Set<string> | null>(null);
  let justAdded = $state<DeviceRow | null>(null);
  let askSync = $state(true);
  /** True when this host answers get_server_visibility: the one "Visible on" header carries the Tailscale and Local network switches. */
  let visibilityTools = $state(false);
  /** Servers of this Tailscale account found on the tailnet: one click, no code. */
  let tailnet = $state<{ name: string; address: string }[]>([]);
  /** After adding a server as a device: "Also use X for downloads / as your library?" */
  let alsoUse = $state("");
  let typedName = $state("");
  let askControl = $state(true);
  /** Bumped to show a fresh single-use code for the next device. */
  let round = $state(0);
  let pairAddress = $state("");
  let pairCode = $state("");
  let link = $state("");
  /** Resolves the "start sharing" question when sharing had to be turned on for another action. */
  let pendingShare: ((started: boolean) => void) | null = null;

  const message = (failure: unknown, fallback: string) =>
    typeof failure === "string" ? failure : failure instanceof Error ? failure.message : fallback;
  const line = $derived(shareStatusLine(status));
  const plainLine = $derived(plainHttpLine(status));
  let remote = $state<RemoteStatus>({ paired: false, enabled: false });
  let download = $state<RemoteStatus>({ paired: false, enabled: false });
  let destination = $state(preferredDestination());
  const canInvite = $derived(capabilities().guest !== true);

  const hasServers = capabilities().remoteServer === true;
  const hasDownloadServer = hasServers && capabilities().tauri === true;
  const servers = $derived<LinkedServer[]>([
    { role: "remote", ...remote },
    { role: "download", ...download, defaultDestination: destination === "server" },
  ]);
  const rows = $derived([...buildDeviceRows(status.clients ?? [], sync), ...serverRows(hasServers ? servers : [])]);
  /** What a pasted link or typed number links to. */
  let role = $state<"device" | "remote" | "download">("device");
  let reviewing = $state<{ payload: PairingPayload; fingerprint: string; fromLink: boolean } | null>(null);
  const hub = $derived(sync ? suggestedHub(sync) : null);
  /** Devices that sync together (a paused link still belongs to the group); servers and plain pairings are listed apart. */
  const inGroup = (row: DeviceRow) => !row.server && (row.syncing || Boolean(row.blocked));
  const syncGroup = $derived(rows.filter(inGroup));
  const pairedOnly = $derived(rows.filter((row) => !inGroup(row)));
  const lastSynced = (at: string) => {
    const date = new Date(at);
    return Number.isNaN(date.getTime()) ? at : date.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  };

  function syncChoice(next: ShareStatus): void {
    if (!next.portChosen) return void (choice = "auto");
    const port = next.configuredPort ?? next.port ?? 8787;
    if ((PORT_CHOICES as readonly number[]).includes(port)) choice = String(port);
    else {
      choice = "custom";
      custom = port;
    }
  }

  async function refreshSync(): Promise<void> {
    try {
      sync = await call<DeviceSyncStatus>("get_device_sync_status");
    } catch {
      sync = null;
    }
  }

  async function readSharing(): Promise<void> {
    try {
      status = await call<ShareStatus>("get_network_share");
      if (!busy && !(choice === "custom" && !status.portChosen)) syncChoice(status);
    } catch {
      /* sharing is not available here (older build) */
    }
  }

  let sharingRefresh: Promise<void> | null = null;
  function refreshSharing(): Promise<void> {
    return sharingRefresh ??= readSharing().finally(() => { sharingRefresh = null; });
  }

  async function readFullRefresh(freshSharing: boolean): Promise<void> {
    if (freshSharing && sharingRefresh) await sharingRefresh;
    await refreshSharing();
    await refreshSync();
    try {
      ownName = await call<{ name: string; default: string; custom: boolean }>("get_device_name");
    } catch {
      ownName = null;
    }
    if (hasServers) {
      remote = await call<RemoteStatus>("remote_status").catch(() => ({ paired: false, enabled: false }));
      if (hasDownloadServer) download = await linkCall<RemoteStatus>("status").catch(() => ({ paired: false, enabled: false }));
    }
  }
  let fullRefresh: Promise<void> | null = null;
  let queuedRefresh: Promise<void> | null = null;

  function startFullRefresh(freshSharing: boolean): Promise<void> {
    return fullRefresh = readFullRefresh(freshSharing).finally(() => { fullRefresh = null; });
  }

  function refresh(): Promise<void> {
    if (!fullRefresh) return startFullRefresh(true);
    // A post-action refresh must read after the action, even if a poll already started.
    return queuedRefresh ??= fullRefresh.then(() => {
      queuedRefresh = null;
      return startFullRefresh(true);
    });
  }

  $effect(() => {
    if (!shouldPoll) return;
    function poll() {
      if (!fullRefresh) void startFullRefresh(false);
    }
    poll();
    const timer = setInterval(poll, intervalMs);
    return () => clearInterval(timer);
  });
  $effect(() => {
    if (!shouldPoll || !status.running || (status.tls?.state && status.tls.state !== "pending")) return;
    const timer = setInterval(() => void refreshSharing(), 2000);
    return () => clearInterval(timer);
  });
  // A device that joined while the Add panel is open gets the one short question.
  $effect(() => {
    if (!adding || !known || justAdded) return;
    const fresh = rows.find((row) => !known!.has(row.key));
    if (fresh) justAdded = fresh;
  });

  async function setShare(args: Record<string, unknown>): Promise<ShareStatus> {
    const direct = inAndroidApp() ? (transport() as { callTool?: <T>(tool: string, args: Record<string, unknown>) => Promise<T> }).callTool : undefined;
    return direct ? await direct.call(transport(), "set_network_share", args) as ShareStatus : await call<ShareStatus>("set_network_share", args);
  }

  async function apply(enabled: boolean, acknowledged = false, port?: number): Promise<void> {
    busy = true;
    error = "";
    try {
      status = await setShare({ enabled, acknowledged, ...(port === undefined ? {} : { port }) });
      confirming = false;
      if (enabled) requestBatteryExemptionIfNeeded();
      syncChoice(status);
      pendingShare?.(status.running);
      pendingShare = null;
      // Sync links that waited for this computer to be visible move again: show their state now.
      void refreshSync();
    } catch (failure) {
      error = message(failure, "Could not change sharing.");
      confirming = false;
      pendingShare?.(false);
      pendingShare = null;
      await refresh();
    } finally {
      busy = false;
    }
  }

  function toggle(on: boolean): void {
    if (!on) return void apply(false);
    if (!status.acknowledged) confirming = true;
    else void apply(true);
  }

  /** Adding a device or starting a party turns sharing on first (asking once what it exposes). */
  function ensureSharing(): Promise<boolean> {
    if (status.running) return Promise.resolve(true);
    return new Promise<boolean>((resolve) => {
      pendingShare = resolve;
      if (!status.acknowledged) confirming = true;
      else void apply(true);
    });
  }

  function cancelConfirm(): void {
    confirming = false;
    pendingShare?.(false);
    pendingShare = null;
  }

  async function setPlainHttp(on: boolean): Promise<void> {
    busy = true;
    error = "";
    try {
      status = await setShare({ enabled: true, plainHttp: on });
    } catch (failure) {
      error = message(failure, "Could not change guest links.");
      await refresh();
    } finally {
      busy = false;
    }
  }

  function choosePort(value: string): void {
    choice = value;
    if (value === "custom") return;
    const port = value === "auto" ? 0 : Number(value);
    if (status.running || status.enabled) void apply(true, false, port);
    else void apply(false, false, port);
  }

  let linkNote = $state("");
  async function linkAgain(peerId: string) {
    // A removal made earlier would refuse the fresh pairing: take it back first (a stop needs nothing).
    try { await call("start_device_sync", { action: "forgetRemoval", peer: peerId }); } catch { /* it was a stop, not a removal */ }
    linkNote = "Now link it again from Share on network and confirm the code.";
    await refresh();
  }
  async function run(tool: string, args: Record<string, unknown>, failure = "That did not work."): Promise<boolean> {
    busy = true;
    error = "";
    try {
      await call(tool, args);
      return true;
    } catch (caught) {
      error = message(caught, failure);
      return false;
    } finally {
      busy = false;
      await refresh();
    }
  }

  async function setSync(row: DeviceRow, on: boolean): Promise<void> {
    if (row.client && row.syncSwitchable) await run("set_device_sync_access", { deviceId: row.client.id, allowed: on }, "Could not change this device's sync.");
    else if (row.peer && !on) await run("stop_device_sync", { peer: row.peer.peerId });
  }
  /** Change some of a device's switches (or give it Full access / nothing). */
  const setAccess = (row: DeviceRow, permissions: Record<string, unknown>, preset?: "full" | "none") =>
    row.client && run("update_paired_device", { deviceId: row.client.id, access: { ...(preset ? { preset } : {}), ...(Object.keys(permissions).length ? { permissions } : {}) } }, "Could not change what this device can do.");
  const setControl = (row: DeviceRow, on: boolean) => setAccess(row, { playback: on ? "full" : "none" });

  /** This device's own name (what linked devices and party guests see), editable in place. */
  let ownName = $state<{ name: string; default: string; custom: boolean } | null>(null);
  let editingName = $state<string | null>(null);
  async function saveOwnName(): Promise<void> {
    if (editingName === null) return;
    if (await run("set_device_name", { name: editingName }, "Could not rename this device.")) editingName = null;
  }

  async function rename(): Promise<void> {
    const target = renaming;
    const row = rows.find((r) => r.key === target?.key);
    if (!target || !row?.client) return;
    if (await run("update_paired_device", { deviceId: row.client.id, name: target.value }, "Could not rename this device.")) renaming = null;
  }

  async function remove(row: DeviceRow): Promise<void> {
    removing = null;
    menu = null;
    if (row.server) {
      const wasEnabled = row.server.enabled;
      if (row.server.role === "download") {
        busy = true;
        try { download = await linkCall<RemoteStatus>("forget"); downloadLink.set(download); } catch (failure) { error = message(failure, "Could not remove the server."); } finally { busy = false; }
      } else if (await run("remote_forget", {}, "Could not remove the server.") && wasEnabled) location.reload();
      return;
    }
    if (row.client && !(await run("revoke_paired_device", { deviceId: row.client.id }, "Could not remove the device."))) return;
    if (row.peer) await run("start_device_sync", { action: "removeDevice", peer: row.peer.peerId });
  }

  async function useServer(enabled: boolean): Promise<void> {
    if (await run("remote_set_enabled", { enabled }, "Could not switch.")) location.reload();
  }
  function makeDefaultDestination(on: boolean): void {
    destination = on ? "server" : "device";
    rememberDestination(destination);
  }

  /** Pair a server found by number or link, as the chosen role. */
  async function pairServer(addresses: string[], code: string, fingerprint: string): Promise<boolean> {
    busy = true;
    error = "";
    try {
      if (role === "download") {
        download = await linkCall<RemoteStatus>("pair", { addresses, code, fingerprint, name: "Home" });
        downloadLink.set(download);
      } else {
        remote = await call<RemoteStatus>("remote_pair", { addresses, code, fingerprint: fingerprint || null });
      }
      return true;
    } catch (failure) {
      error = message(failure, "Pairing failed.");
      return false;
    } finally {
      busy = false;
      await refresh();
    }
  }

  /** The typed number: search this network, the tailnet and servers seen before; link a server or pair a device. */
  async function pairByNumber(code: string): Promise<void> {
    if (role === "device") return void (await run("start_device_sync", { action: "pairPeer", code }, "Could not pair with that number."));
    try {
      const hosts = [remote.address, download.address].flatMap((a) => { try { return a ? [new URL(a).hostname] : []; } catch { return []; } });
      const found = await call<{ addresses: string[]; fingerprint: string }>("discover_pairing_host", { code, hosts });
      if (await pairServer(found.addresses, code, found.fingerprint)) closeAdd();
    } catch (failure) {
      error = message(failure, "Pairing failed.");
    }
  }

  /** A pasted link works over any network (a tailnet, the internet). A server link is read first; its certificate is confirmed when the link carries none. */
  async function reviewLink(): Promise<void> {
    busy = true;
    error = "";
    try {
      if (inAndroidApp() && role === "device") {
        error = connectRemote(link);
        if (!error) link = "";
        return;
      }
      const parsed = await call<PairingPayload>("remote_parse_pairing", { text: link });
      if (!parsed.addresses.length) { error = "That is only a code. Paste the full link."; return; }
      if (role === "device") {
        await call("start_device_sync", { action: "pairPeer", address: parsed.addresses[0], code: parsed.code });
        link = "";
        return;
      }
      let fingerprint = parsed.fingerprint ?? "";
      if (!fingerprint) {
        for (const address of parsed.addresses) {
          try { fingerprint = await call<string>("remote_probe_fingerprint", { address }); break; } catch { /* try the next address */ }
        }
      }
      reviewing = { payload: parsed, fingerprint, fromLink: Boolean(parsed.fingerprint) };
      if (reviewing.fromLink) await confirmLink();
    } catch (failure) {
      error = message(failure, "Could not read the pairing link.");
    } finally {
      busy = false;
      await refresh();
    }
  }
  async function confirmLink(): Promise<void> {
    if (!reviewing) return;
    if (await pairServer(reviewing.payload.addresses, reviewing.payload.code, reviewing.fingerprint)) { reviewing = null; link = ""; closeAdd(); }
  }
  async function pairAdvanced(): Promise<void> {
    if (await run("start_device_sync", { action: "pairPeer", address: pairAddress.trim(), code: pairCode.trim() }, "Pairing failed.")) { pairAddress = ""; pairCode = ""; }
  }
  /** Android: the camera scan or a pasted link opens the other device's Burrata in this app. */
  async function scan(): Promise<void> {
    try {
      const text = await scanPairingQr();
      if (text) error = connectRemote(text);
    } catch (failure) {
      error = message(failure, "Could not scan.");
    }
  }

  async function openAdd(): Promise<void> {
    error = "";
    if (!(await ensureSharing())) return;
    known = deviceKeys(rows);
    justAdded = null;
    askSync = true;
    askControl = true;
    adding = true;
    void call<{ servers: { name: string; address: string }[] }>("list_tailnet_servers").then((found) => (tailnet = found.servers ?? [])).catch(() => (tailnet = []));
  }
  const kindOf = { device: "device", remote: "library", download: "downloads" } as const;
  /** Add a server of the same Tailscale account: the server asks Tailscale who this device belongs to, so no code. */
  async function addTailnet(server: { name: string }): Promise<void> {
    const added = await run("link_server", { kind: kindOf[role], tailnet: server.name, name: server.name }, `Could not add ${server.name}.`);
    if (!added) return;
    // A server added as a device may also serve as the library or the download server: ask, never assume.
    if (role === "device") alsoUse = server.name;
    else closeAdd();
  }
  async function alsoUseAs(kind: "library" | "downloads"): Promise<void> {
    const name = alsoUse;
    alsoUse = "";
    await run("link_server", { kind, tailnet: name, name }, `Could not use ${name} that way.`);
  }
  function closeAdd(): void {
    adding = false;
    known = null;
    justAdded = null;
  }
  /** After pairing: apply the two answers (both on by default). */
  async function finishAdd(another = false): Promise<void> {
    const row = justAdded;
    if (row?.client) {
      if (row.syncSwitchable && askSync !== row.syncing) await setSync(row, askSync);
      if (row.controlSwitchable && askControl !== row.control) await setControl(row, askControl);
    } else if (row?.peer && !askSync) {
      await setSync(row, false);
    }
    if (!another) return closeAdd();
    known = deviceKeys(rows);
    justAdded = null;
    askSync = true;
    askControl = true;
    round += 1;
  }
  const answerFor = $derived(justAdded ? rows.find((row) => row.key === justAdded!.key) ?? justAdded : null);
</script>

<svelte:document onvisibilitychange={() => { documentVisible = document.visibilityState !== "hidden"; }} />

<section class="settings-group" aria-labelledby="devices-sharing-title" data-testid="devices-and-sharing">
  <h2 id="devices-sharing-title">Devices &amp; Sharing</h2>
  <ServerVisibility editable={!capabilities().web || transport().allows?.("set_server_visibility") !== false} name={ownName?.name ?? (inAndroidApp() ? "This phone" : capabilities().web ? "This server" : "This computer")} onresolved={(shown) => (visibilityTools = shown)} onchanged={() => void refresh()} />
    {#if !visibilityTools}<div class="setting-row">
      <label for="network-share-toggle"><strong>Visible on:</strong> Local network · {status.running ? "on" : "off"}</label>
      <input type="checkbox" class="setting-switch" id="network-share-toggle" aria-label="Visible on your network" disabled={busy || status.offSavePending} checked={status.running} onchange={(event) => toggle(event.currentTarget.checked)} />
    </div>{/if}
  {#if confirming}
    <div class="network-share-confirm" role="alertdialog" aria-labelledby="network-share-confirm-title">
      <h3 id="network-share-confirm-title">What sharing exposes</h3>
      <ul>
        <li>Devices on your network can connect only after you pair them with a code or QR.</li>
        <li>What a connected device can see or change depends on its access.</li>
        <li>Stop sharing here at any time. It also stops when the app closes.</li>
      </ul>
      <button type="button" class="primary" onclick={() => void apply(true, true)} disabled={busy}>Start sharing</button>
      <button type="button" class="secondary" onclick={cancelConfirm}>Cancel</button>
    </div>
  {/if}

  <div class="setting-row">
    <h3 class="devices-heading">Your devices</h3>
    <button type="button" class="primary" data-testid="add-device" disabled={busy} onclick={() => void openAdd()}>+ Add a device</button>
  </div>
  <p class="settings-group-hint">This computer{ownName ? ` · ${ownName.name}` : ""}</p>
  {#each sync?.incoming ?? [] as request (request.peerId)}
    <div class="devices-request" role="alertdialog" aria-label={`Sync request from ${request.name}`}>
      <strong>{request.name}</strong> wants to sync: {categoriesLabel(request.categories)}.
      {#if request.accepted}
        <p>Enter this code on {request.name}: <code data-testid="sync-code">{request.code}</code></p>
      {:else}
        <button type="button" class="primary" disabled={busy} onclick={() => void run("start_device_sync", { action: "accept", peer: request.peerId })}>Accept</button>
        <button type="button" class="secondary" disabled={busy} onclick={() => void run("start_device_sync", { action: "decline", peer: request.peerId })}>Decline</button>
      {/if}
    </div>
  {/each}
  {#each sync?.outgoing ?? [] as waiting (waiting.peerId)}
    <div class="devices-request" data-testid="awaiting-code">
      <p>Accept the request on <strong>{waiting.name}</strong>, then type the code it shows.</p>
      <input inputmode="numeric" maxlength="6" aria-label={`Code from ${waiting.name}`} bind:value={codes[waiting.peerId]} />
      <button type="button" class="primary" disabled={busy || (codes[waiting.peerId] ?? "").length < 6} onclick={() => void run("start_device_sync", { action: "confirm", peer: waiting.peerId, code: codes[waiting.peerId] })}>Confirm</button>
    </div>
  {/each}
  {#each (status.clients ?? []).filter((c) => c.syncRequested && !c.guest) as client (client.id)}
    <div class="devices-request" role="alertdialog" aria-label={`Sync request from ${client.name}`}>
      Allow <strong>{client.name}</strong> to sync your library and connections?
      <button type="button" class="primary" disabled={busy} onclick={() => void run("set_device_sync_access", { deviceId: client.id, allowed: true })}>Accept</button>
      <button type="button" class="secondary" disabled={busy} onclick={() => void run("set_device_sync_access", { deviceId: client.id, allowed: false })}>Decline</button>
    </div>
  {/each}
  {#each sync?.pendingApproval ?? [] as device (device.deviceId)}
    <div class="devices-request" data-testid="pending-approval">
      <span><strong>{device.name}</strong> joined your devices through a server. Check that its key fingerprint reads <code>{device.fingerprint}</code>, then approve it before connections are shared with it.</span>
      <button type="button" class="primary" disabled={busy} onclick={() => void run("start_device_sync", { action: "approveDevice", peer: device.deviceId })}>Approve {device.name}</button>
    </div>
  {/each}

  {#snippet deviceItem(row: DeviceRow)}
        <li data-testid="device-row">
          <div class="devices-info">
            {#if renaming?.key === row.key}
              <form class="devices-rename" onsubmit={(event) => { event.preventDefault(); void rename(); }}>
                <input aria-label="Device name" maxlength="64" bind:value={renaming.value} />
                <button type="submit" class="primary" disabled={busy || !renaming.value.trim()}>Save</button>
                <button type="button" class="secondary" onclick={() => (renaming = null)}>Cancel</button>
              </form>
            {:else}
              <span class="devices-name">{row.name}</span>
            {/if}
            <span class="devices-status" data-testid="device-status" title={row.statusTip || undefined}>{row.status}</span>
            {#if row.peer?.hub}<span class="devices-hub" data-testid="device-hub" title="Suggested sync hub">Hub</span>{/if}
            {#if row.peer?.lastSyncAt}<span class="devices-status" data-testid="device-last-sync">Synced {lastSynced(row.peer.lastSyncAt)}</span>{/if}
            {#if row.blocked}
              <span class="devices-blocked" data-testid="device-blocked">{#if /^Waiting for /.test(row.blocked.reason)}{row.blocked.waiting}{:else}{row.blocked.reason}. {row.blocked.waiting}{/if}</span>
              {#if row.peer?.canResume}
                <button type="button" class="devices-fix secondary" data-testid="device-resume" disabled={busy} onclick={() => void run("start_device_sync", { action: "syncNow", peer: row.peer!.peerId })}>Resume</button>
              {/if}
              {#if row.blocked.fix === "turnOnSharing"}
                <button type="button" class="devices-fix secondary" data-testid="device-fix" disabled={busy} onclick={() => void ensureSharing()}>Turn on visibility</button>
              {/if}
            {/if}
            {#if linkNote && row.peer?.state === "stopped"}<span class="devices-blocked" data-testid="device-link-note">{linkNote}</span>{/if}
            {#if row.peer?.state === "stopped"}
              {#if row.peer.canLinkAgain}
                <button type="button" class="devices-fix secondary" data-testid="device-link-again" disabled={busy} onclick={() => void linkAgain(row.peer!.peerId)}>Link again</button>
              {/if}
            {/if}
            {#if row.peer?.lastError && row.peer.state !== "stopped"}<span class="settings-error">{row.peer.lastError}</span>{/if}
          </div>
          <div class="devices-menu" use:dismissWhile={{ open: menu === row.key, onDismiss: () => { if (menu === row.key) menu = null; } }}>
            <button type="button" class="secondary" aria-label={`Manage ${row.name}`} aria-expanded={menu === row.key} onclick={() => { removing = null; menu = menu === row.key ? null : row.key; }}>Manage</button>
            {#if menu === row.key}
              <div class="devices-menu-list" role="group" aria-label={`Actions for ${row.name}`}>
                {#if row.server}
                  {#if row.server.role === "remote"}
                    <button type="button" class="secondary" disabled={busy} onclick={() => void useServer(!row.server!.enabled)}>{row.server.enabled ? "Use this computer's library" : "Use this server's library"}</button>
                  {:else}
                    <label><input type="checkbox" checked={destination === "server"} onchange={(event) => makeDefaultDestination(event.currentTarget.checked)} /> Send downloads here by default</label>
                  {/if}
                {:else}
                {#if row.client?.access}
                  <details>
                    <summary>Permissions</summary>
                    <DeviceAccess name={row.name} access={row.client.access} {busy} onchange={(change, preset) => void setAccess(row, change, preset)} />
                  </details>
                {:else}
                  <label>
                    <input type="checkbox" checked={row.syncing} disabled={busy || !(row.syncSwitchable || (row.peer && row.syncing))} onchange={(event) => void setSync(row, event.currentTarget.checked)} /> Sync library and connections
                  </label>
                  {#if row.client}
                    <label>
                      <input type="checkbox" checked={row.control} disabled={busy || !row.controlSwitchable} onchange={(event) => void setControl(row, event.currentTarget.checked)} /> Allow it to control playback here
                    </label>
                  {/if}
                {/if}
                {#if row.client}
                  <button type="button" class="secondary" onclick={() => { renaming = { key: row.key, value: row.name }; menu = null; }}>Rename</button>
                {/if}
                {/if}
                {#if removing === row.key}
                  <span class="devices-confirm">Remove {row.name}? It stops working at once and must be added again.</span>
                  <button type="button" class="danger" disabled={busy} onclick={() => void remove(row)}>Remove</button>
                  <button type="button" class="secondary" onclick={() => (removing = null)}>Cancel</button>
                {:else}
                  <button type="button" class="danger" onclick={() => (removing = row.key)}>Remove</button>
                {/if}
              </div>
            {/if}
          </div>
        </li>
  {/snippet}
  {#if rows.length === 0}
    <p class="settings-group-hint" data-testid="no-devices">No other devices linked.</p>
  {:else}
    {#if (sync?.conflictLog?.total ?? 0) > 0}
      <details class="sync-conflicts" data-testid="sync-conflicts">
        <summary>{sync!.conflictLog!.total} conflict{sync!.conflictLog!.total === 1 ? "" : "s"} resolved</summary>
        <p class="settings-group-hint">When two devices changed the same note at once, both texts were kept.</p>
        <ul>
          {#each sync!.conflictLog!.items as item (item.at + item.label + item.otherDevice)}
            <li>{item.kind === "bookmark" ? "Bookmark note" : "Note"} “{item.label || "untitled"}”: kept the text from {item.otherDevice} as a second note · {new Date(item.at).toLocaleString()}</li>
          {/each}
        </ul>
      </details>
    {/if}
    {#if syncGroup.length}
      <div class="devices-group" data-testid="sync-group" role="group" aria-label="Syncing together">
        <h4>Syncing together</h4>
        <ul class="devices-list" data-testid="device-list">
          {#each syncGroup as row (row.key)}{@render deviceItem(row)}{/each}
        </ul>
      </div>
    {/if}
    {#if pairedOnly.length}
      <div class="devices-group devices-paired" data-testid="paired-only" role="group" aria-label="Paired, not syncing">
        <h4>{syncGroup.length ? "Paired only (not syncing)" : "Paired devices"}</h4>
        <ul class="devices-list" data-testid={syncGroup.length ? "paired-list" : "device-list"}>
          {#each pairedOnly as row (row.key)}{@render deviceItem(row)}{/each}
        </ul>
      </div>
    {/if}
  {/if}
  {#if hub}
    <div class="devices-request" data-testid="hub-suggestion">
      <span><strong>{hub.name}</strong> is in your devices. Sync through it? It keeps everything in step even when your devices are not online together.</span>
      <button type="button" class="secondary" disabled={busy} onclick={() => void run("start_device_sync", { action: "request", peer: hub.peer, categories: ["library", "history", "settings", "connections", "sources"] })}>Sync through {hub.name}</button>
    </div>
  {/if}
  <section aria-labelledby="devices-guests-title">
    <div class="setting-row">
      <h3 class="devices-heading" id="devices-guests-title">Guests</h3>
      {#if canInvite}
        <button type="button" class="primary" disabled={busy} onclick={() => (guestLinkOpen = true)}>QR &amp; link</button>
      {/if}
    </div>
    <GuestAccessSection running={status.running} {busy} bind:showLink={guestLinkOpen} {ensureSharing} />
    <!-- Keep the child mounted so it can discover and manage a party started elsewhere. -->
  </section>
  <section aria-label="Party">
    <div hidden={!party?.active && !canInvite}>
      <PartySection running={status.running} {busy} bind:party {ensureSharing} />
    </div>
    {#if party?.active}
      <details>
        <summary>Party guests and settings</summary>
        <PartyPanel {party} onchange={(next) => (party = next)} />
      </details>
    {/if}
  </section>

  {#if error}<p class="settings-error" role="alert">{error}</p>{/if}
  {#if status.offSavePending}
    {#if !error}<p class="settings-error" role="alert">Sharing is stopped but may restart when Burrata opens.</p>{/if}
    <button type="button" class="primary" disabled={busy} onclick={() => void apply(false)}>Retry saving Off</button>
  {:else if !status.running && status.enabled && status.error}
    <p class="settings-error" role="alert">Could not start: {status.error}</p>
  {/if}
  {#if status.running && status.error && !error && status.error !== status.plainHttp?.error}<p class="settings-error" role="alert" data-testid="share-warning">{status.error}</p>{/if}

  <details class="network-share-advanced" data-testid="share-advanced">
    <summary>Advanced</summary>
  {#if ownName}
    <div class="setting-row own-name" data-testid="own-device-name-row">
      {#if editingName === null}
        <span>Name: <strong data-testid="own-device-name">{ownName.name}</strong></span>
        <button type="button" class="icon-button" aria-label="Rename this device" data-testid="own-name-edit" onclick={() => (editingName = ownName?.name ?? "")}>✎</button>
      {:else}
        <form class="devices-rename" onsubmit={(event) => { event.preventDefault(); void saveOwnName(); }}>
          <input aria-label="This device's name" data-testid="own-name-input" maxlength="64" placeholder={ownName.default} bind:value={editingName} />
          <button type="submit" class="primary" disabled={busy}>Save</button>
          <button type="button" class="secondary" onclick={() => (editingName = null)}>Cancel</button>
        </form>
      {/if}
    </div>
  {/if}
  {#if line}<p class="settings-group-hint" role="status" data-testid="share-status-line">{line}</p>{/if}

    <div class="setting-row">
      <label for="network-share-port">Port</label>
      <select id="network-share-port" value={choice} disabled={busy} onchange={(event) => choosePort(event.currentTarget.value)}>
        <option value="auto">Automatic{status.running && !status.portChosen && status.port ? ` (${status.port})` : ""}</option>
        {#each PORT_CHOICES as port (port)}<option value={String(port)}>{port}</option>{/each}
        <option value="custom">Custom…</option>
      </select>
      {#if choice === "custom"}
        <input type="number" min="1024" max="65535" bind:value={custom} aria-label="Custom port" disabled={busy} />
        <button type="button" class="secondary" disabled={busy || !(custom >= 1024 && custom <= 65535)} onclick={() => choosePort(String(custom))}>Use</button>
      {/if}
    </div>
    {#if status.running}
      <label class="setting-row network-share-plain" for="network-share-plain-http">
        <span>Use plain HTTP for guest links <small>(no encryption; use only on a trusted local network)</small></span>
        <input type="checkbox" class="setting-switch" id="network-share-plain-http" data-testid="plain-http-toggle" disabled={busy} checked={status.plainHttpEnabled !== false} onchange={(event) => void setPlainHttp(event.currentTarget.checked)} />
      </label>
    {/if}
    {#if plainLine}<p class="settings-error" role="alert" data-testid="plain-http-problem">{plainLine}</p>{/if}
    {#if status.running}
      <dl class="network-share-details">
        <dt>Address</dt><dd>{status.url ?? "-"}</dd>
        <dt>Fingerprint</dt><dd class="mono">{status.fingerprint}</dd>
        <dt>Status</dt><dd data-testid="share-status-detail">{status.tls?.message ?? "Running"}</dd>
      </dl>
    {/if}
    {#if sync?.fingerprint}<small data-testid="own-fingerprint">This device's key fingerprint: <code>{sync.fingerprint}</code></small>{/if}
    {#if sync?.connections?.length}
      <ul class="devices-outcomes" data-testid="connection-outcomes">
        {#each sync.connections as item (item.provider)}<li>{outcomeLabel(item.provider, item.outcome)}</li>{/each}
      </ul>
    {/if}
    {#if sync?.trash?.length}
      <details data-testid="sync-trash">
        <summary>Trash ({sync.trash.length}) · kept 30 days on every device</summary>
        <ul>
          {#each sync.trash as item (item.kind + item.key)}
            <li>{item.label} <small>{item.kind}</small>
              <button type="button" class="secondary" disabled={busy} onclick={() => void run("start_device_sync", { action: "restore", kind: item.kind, key: item.key })}>Restore</button></li>
          {/each}
        </ul>
      </details>
    {/if}
    <label class="devices-connections-switch"><input type="checkbox" checked={sync?.connectionsEnabled !== false} disabled={busy} onchange={(event) => void run("start_device_sync", { action: "setConnections", enabled: event.currentTarget.checked }, "Could not change connection sharing.")} /> Share and receive sign-ins on this device</label>
    {#if sync && !sync.hub && sync.connectionsEnabled !== false}
      <details>
        <summary>Receive sign-ins on this device</summary>
        <p class="settings-group-hint">Existing sign-ins stay on this device.</p>
        {#each Object.entries(providerNames) as [id, name]}
          <label class="setting-row">{name}
            <input type="checkbox" class="setting-switch" aria-label={`Receive ${name}`} checked={receiving.includes(id)}
              disabled={busy} onchange={(event) => void receiveProvider(id, event.currentTarget.checked)} />
          </label>
        {/each}
      </details>
    {/if}
    <details data-testid="pair-advanced">
      <summary>Add by address</summary>
      <p class="settings-group-hint">Use this when the other device is not on this network: its address and pairing code.</p>
      <input aria-label="Other device address" placeholder="https://192.168.1.5:7878" bind:value={pairAddress} autocomplete="off" spellcheck="false" />
      <input aria-label="Pairing code" placeholder="Pairing code" bind:value={pairCode} autocomplete="off" spellcheck="false" />
      <button type="button" class="primary" disabled={busy || !pairAddress.trim() || !pairCode.trim()} onclick={() => void pairAdvanced()}>Add device</button>
    </details>
  </details>
</section>
{#if adding}
  {#key round}<ShareQrView role="owner" onclose={closeAdd}>
    {#if answerFor}
      <div class="devices-added" role="group" aria-label={`${answerFor.name} was added`} data-testid="device-added">
        <p><strong>{answerFor.name}</strong> was added.</p>
        <label><input type="checkbox" bind:checked={askSync} disabled={!answerFor.syncSwitchable && !answerFor.peer} /> Sync library and connections</label>
        <label><input type="checkbox" bind:checked={askControl} disabled={!answerFor.controlSwitchable} /> Allow it to control playback here</label>
        <button type="button" class="secondary" disabled={busy} onclick={() => void finishAdd()}>Done</button>
        <button type="button" class="primary" disabled={busy} data-testid="add-another" onclick={() => void finishAdd(true)}>Add another device</button>
      </div>
    {:else}
      {#if hasServers}
        <label class="devices-role">Add it as
          <select bind:value={role} aria-label="Add it as">
            <option value="device">A device to sync and control</option>
            <option value="remote">A remote library (use its music here)</option>
            {#if hasDownloadServer}<option value="download">A download server</option>{/if}
          </select>
        </label>
      {/if}
      {#if tailnet.filter((server) => !rows.some((row) => row.name.toLowerCase() === server.name.toLowerCase())).length}
        <div class="devices-tailnet" data-testid="tailnet-servers">
          <strong>Found on Tailscale</strong>
          {#each tailnet.filter((server) => !rows.some((row) => row.name.toLowerCase() === server.name.toLowerCase())) as server (server.address)}
            <span>{server.name} <button type="button" class="secondary" disabled={busy} onclick={() => void addTailnet(server)}>Add</button></span>
          {/each}
          <small>Signed in to the same Tailscale account: no code needed.</small>
        </div>
      {/if}
      <div class="devices-tailnet" data-testid="tailnet-name">
        <label>Add a Tailscale device by name
          <input aria-label="Tailscale name" placeholder="junco" bind:value={typedName} autocomplete="off" autocapitalize="off" spellcheck="false" />
        </label>
        <button type="button" class="secondary" disabled={busy || !typedName.trim()} onclick={() => { const name = typedName.trim(); typedName = ""; void addTailnet({ name }); }}>Add</button>
      </div>
      {#if alsoUse}
        <div class="devices-request" role="group" aria-label="Also use this server" data-testid="also-use">
          <span><strong>{alsoUse}</strong> was added. Also use it for:</span>
          <button type="button" class="secondary" onclick={() => void alsoUseAs("downloads")}>Downloads</button>
          <button type="button" class="secondary" onclick={() => void alsoUseAs("library")}>Your library</button>
          <button type="button" class="secondary" onclick={() => (alsoUse = "")}>No thanks</button>
        </div>
      {/if}
      {#if scanAvailable()}<button type="button" class="secondary" data-testid="scan-qr" onclick={() => void scan()}>Scan the other device's QR code</button>{/if}
      <PairCodeField {busy} label="Enter a code from another device" onComplete={pairByNumber} onLink={(text) => { link = text; return reviewLink(); }} hint="Type the number the other device shows. It looks on this network and your tailnet, and pairs when the last digit is in." />
      <label class="devices-link" data-testid="paste-link">Or paste a link (works over Tailscale or the internet)
        <input aria-label="Pairing link" placeholder="burrata://pair?…  or  https://…/#pair=…" bind:value={link} autocomplete="off" autocapitalize="off" spellcheck="false" />
      </label>
      <button type="button" class="primary" disabled={busy || !link.trim()} onclick={() => void reviewLink()}>{reviewing ? "Check again" : "Connect"}</button>
      {#if reviewing && !reviewing.fromLink}
        <div class="devices-request" role="group" aria-label="Confirm the server">
          <p>Server: <strong>{reviewing.payload.addresses.join(", ")}</strong></p>
          <p>The server presented this certificate fingerprint. Continue only if it matches the one <code>burrata-daemon fingerprint</code> prints on the server:</p>
          <p><code>{reviewing.fingerprint}</code></p>
          <button type="button" class="primary" disabled={busy} onclick={() => void confirmLink()}>They match: pair</button>
          <button type="button" class="secondary" onclick={() => (reviewing = null)}>Cancel</button>
        </div>
      {/if}
    {/if}
  </ShareQrView>{/key}
{/if}

<style>
  .mono { font-family: monospace; font-size: 0.8rem; word-break: break-all; }
  .network-share-confirm, .devices-request, .devices-added { border: 1px solid var(--border, #444); border-radius: 8px; padding: 0.8rem; margin: 0.6rem 0; }
  .devices-added { background: var(--surface); display: grid; gap: 0.4rem; text-align: left; }
  .network-share-details { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.2rem 0.8rem; }
  .network-share-details dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
  .network-share-advanced { margin-top: 0.6rem; }
  .devices-tailnet { display: grid; gap: 0.3rem; margin: 0.4rem 0; }
  .devices-group { border: 1px solid var(--border, #444); border-radius: 10px; padding: 0.6rem 0.8rem; margin: 0.5rem 0; }
  .devices-group h4 { margin: 0 0 0.2rem; font-size: 0.95rem; }
  .devices-paired { border-style: dashed; }
  .devices-hub { font-size: 0.8em; color: var(--accent, #b8ec8c); }
  .devices-heading { margin: 0.8rem 0 0.3rem; font-size: 1rem; }
  .devices-list, .devices-outcomes { list-style: none; margin: 0; padding: 0; display: grid; gap: 0.4rem; }
  .devices-list li { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 0.4rem; align-items: center; position: relative; }
  .devices-info { display: grid; min-width: 0; }
  .devices-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .devices-status { opacity: 0.7; font-size: 0.85em; }
  .devices-blocked { font-size: 0.85em; color: var(--warn, #e8b44c); }
  .devices-fix { justify-self: start; margin-top: 0.2rem; }
  .devices-rename { display: flex; flex-wrap: wrap; gap: 0.4rem; }
  .devices-menu { position: relative; }
  .devices-menu-list { position: absolute; right: 0; top: 100%; z-index: 20; min-width: 15rem; max-width: calc(100vw - 2rem); display: grid; gap: 0.4rem; padding: 0.6rem; background: var(--raised); border: 1px solid var(--border, #444); border-radius: 8px; }
  .devices-menu-list label { display: flex; gap: 0.5rem; align-items: center; }
  .devices-confirm { font-size: 0.85em; }
</style>
