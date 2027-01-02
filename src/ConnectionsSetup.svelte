<script lang="ts">
  import { confirmDialog } from "./lib/confirm.svelte";
  import { approveDeletion } from "./lib/undo-removal.svelte";
  import SettingsDisclosure from "./SettingsDisclosure.svelte";
  import LanguagePicker from "./LanguagePicker.svelte";
  import { languageName } from "./lib/languages";
  import InfoPopover from "./InfoPopover.svelte";
  import SettingChoice from "./SettingChoice.svelte";
  import SettingRow from "./SettingRow.svelte";
  import { onMount, onDestroy } from "svelte";
  import { call, desktop } from "./lib/api";
  import { aiTasks, translationModel, type TaskModels } from "./lib/ai-tasks";
  interface LyricsTranslationConfig { aiFirst?: boolean; provider?: "openaiCompatible" | "googleFree" | "auto"; enabled: boolean; baseUrl: string; model: string; targetLanguage: string; taskModels?: TaskModels; artistTexts?: "on" | "off"; /** For songs in that language; none: the last one used. */ secondLanguage?: string; lastLanguage?: string }
  interface Config { slskd: { enabled: boolean; baseUrl: string; downloadsPath: string; downloadSubfolder: string }; discogsEnabled: boolean; lastfmEnabled: boolean; acoustidEnabled?: boolean; lyricsTranslation?: LyricsTranslationConfig }
  interface Credential { present: boolean; sessionOnly: boolean; error?: string | null }
  interface Status { aiMatchingError?: string; aiRevision?: string; settings: Config; slskdCredential: Credential; discogsCredential: Credential; lastfmCredential: Credential; acoustidCredential?: Credential; setlistfmCredential?: Credential; acoustidBuiltinKeyAvailable?: boolean; lyricsTranslationCredential?: Credential; contextLookupAvailable?: boolean }
  interface SlskdShare { id: string; alias: string; localPath?: string | null; remotePath?: string | null; files: number; directories: number; excluded: boolean }
  interface SlskdSharesStatus { managed: boolean; canEdit: boolean; shares: SlskdShare[]; guidance: string; warning?:string|null }
  interface ManagedDownloadSettings { slots: number; speedLimitKib: number | null; retryAttempts: number; retryDelayMs: number; retryMaxDelayMs: number; partialPolicy: "resume" | "overwrite" }
  interface ManagedDownloadState { managed: boolean; canEdit: boolean; settings: ManagedDownloadSettings | null; guidance: string }
  let { matchingIssue, onChanged = (_status: Status) => {} }: { matchingIssue?: string; onChanged?: (status: Status) => void } = $props();
  let config = $state<Config>({ slskd: { enabled: false, baseUrl: "http://localhost:5030", downloadsPath: "", downloadSubfolder: "" }, discogsEnabled: true, lastfmEnabled: false, lyricsTranslation: { enabled: false, baseUrl: "https://api.openai.com/v1", model: "", targetLanguage: "en" } });
  let status = $state<Status | null>(null), slskdKey = $state(""), discogsToken = $state(""), lastfmKey = $state(""), acoustidKey = $state(""), lyricsTranslationKey = $state(""), setlistfmKey = $state(""), sessionOnly = $state(false);
  let clear = $state<Record<string, boolean>>({}), busy = $state(false), message = $state("");
  let checks = $state<{ provider: string; available: boolean; message: string }[]>([]);
  interface SoulseekShare { mode: "off" | "library" | "chosen"; chosenTracks: number; linkedFiles: number; managed: boolean; sharedWithSoulseek: boolean; guidance: string }
  let soulseekShare = $state<SoulseekShare | null>(null), shareModeBusy = $state(false), shareModeMessage = $state("");
  async function loadShareMode() {
    try { soulseekShare = await call<SoulseekShare>("get_soulseek_share"); } catch { soulseekShare = null; }
  }
  async function chooseShareMode(mode: SoulseekShare["mode"]) {
    if (shareModeBusy || soulseekShare?.mode === mode) return;
    shareModeBusy = true; shareModeMessage = "";
    try {
      soulseekShare = await call<SoulseekShare>("set_soulseek_share", { mode });
      shareModeMessage = mode === "off" ? "" : mode === "library" ? "Your library is shared with hard links; no extra disk space is used." : "Only the items you choose are shared.";
    } catch (error) { shareModeMessage = `Could not change sharing: ${String(error)}`; }
    finally { shareModeBusy = false; }
  }
  let slskdSharesStatus = $state<SlskdSharesStatus | null>(null), shareDirectoryPath = $state(""), sharesBusy = $state(false), sharesLoading = $state(false), sharesMessage = $state("");
  let downloadState = $state<ManagedDownloadState | null>(null), downloadDraft = $state<ManagedDownloadSettings>({ slots: 32, speedLimitKib: null, retryAttempts: 3, retryDelayMs: 5000, retryMaxDelayMs: 60000, partialPolicy: "resume" }), downloadBusy = $state(false), downloadLoading = $state(false), downloadMessage = $state("");
  let alive = true;
  let slskdOpen = $state(false);
  onDestroy(() => { alive = false; });
  let initial: Config;
  function changes(before: object, after: object): Record<string, unknown> {
    const patch: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(after)) {
      const previous = (before as Record<string, unknown>)[key];
      if (value && typeof value === "object") {
        const nested = changes(previous && typeof previous === "object" ? previous : {}, value);
        if (Object.keys(nested).length) patch[key] = nested;
      } else if (value !== previous) patch[key] = value ?? null;
    }
    return patch;
  }
  function apply(value: Status) {
    if (!alive) return;
    status = value; config = structuredClone(value.settings);
    config.lyricsTranslation ??= { enabled: false, baseUrl: "https://api.openai.com/v1", model: "", targetLanguage: "en" };
    config.slskd.downloadSubfolder ??= "";
    config.slskd.baseUrl ||= "http://localhost:5030";
    initial = $state.snapshot(config);
    onChanged(value);
    if (slskdOpen) { void loadShares(value); void loadDownloadSettings(value); void loadShareMode(); }
  }
  function applyDownloadState(value: ManagedDownloadState) {
    // Clone the plain IPC response before assigning it to reactive state.
    const draft = value.settings ? structuredClone(value.settings) : null;
    downloadState = value;
    if (draft) downloadDraft = draft;
  }
  async function loadDownloadSettings(current = status) {
    if (!current?.settings.slskd.enabled) { downloadState = null; return; }
    downloadLoading = true; downloadMessage = ""; downloadState = null;
    try {
      applyDownloadState(await call<ManagedDownloadState>("get_managed_slskd_download_settings"));
    } catch (error) { downloadMessage = `Could not read download settings: ${String(error)}`; }
    finally { downloadLoading = false; }
  }
  async function saveDownloadSettings() {
    if (!downloadState?.canEdit || downloadBusy || downloadLoading) return;
    downloadBusy = true; downloadMessage = "";
    try {
      const updated = await call<ManagedDownloadState>("save_managed_slskd_download_settings", { settings: downloadDraft });
      applyDownloadState(updated);
      downloadMessage = updated.guidance;
    } catch (error) { downloadMessage = String(error); }
    finally { downloadBusy = false; }
  }
  onMount(() => { if (desktop()) void call<Status>("get_connections").then(apply).catch((error) => message = String(error)); });
  async function loadShares(current = status) {
    if (!current?.settings.slskd.enabled || !current.slskdCredential.present) {
      slskdSharesStatus = null;
      sharesMessage = current?.settings.slskd.enabled ? "Save a slskd API key to inspect its configured shares." : "Enable and connect slskd to inspect its configured shares.";
      return;
    }
    sharesLoading = true; sharesMessage = "";
    try { slskdSharesStatus = await call<SlskdSharesStatus>("get_slskd_shares"); }
    catch (error) { sharesMessage = `Could not read slskd shares: ${String(error)}`; }
    finally { sharesLoading = false; }
  }
  async function rescanShares() {
    sharesBusy = true; sharesMessage = "";
    try {
      slskdSharesStatus = await call<SlskdSharesStatus>("rescan_slskd_shares");
      sharesMessage = "slskd share scan requested.";
    } catch (error) { sharesMessage = `Could not start a share scan: ${String(error)}`; }
    finally { sharesBusy = false; }
  }
  async function addManagedShare() {
    const directoryPath = shareDirectoryPath.trim();
    if (!directoryPath) return;
    sharesBusy = true; sharesMessage = "";
    try {
      slskdSharesStatus = await call<SlskdSharesStatus>("add_managed_slskd_share", { directoryPath });
      shareDirectoryPath = "";
      sharesMessage = "Folder added to the managed slskd shares.";
    } catch (error) { sharesMessage = `Could not add folder: ${String(error)}`; }
    finally { sharesBusy = false; }
  }
  async function removeManagedShare(shareId: string) {
    if (!await confirmDialog("Other Soulseek users can no longer download from it. No files are deleted.", { title: "Stop sharing this folder?", confirmLabel: "Stop sharing", danger: true })) return;
    sharesBusy = true; sharesMessage = "";
    try {
      slskdSharesStatus = await approveDeletion({ tools: ["remove_managed_slskd_share"], target: shareId }, () => call<SlskdSharesStatus>("remove_managed_slskd_share", { shareId }));
      sharesMessage = "Folder removed from the managed slskd shares.";
    } catch (error) { sharesMessage = `Could not remove folder: ${String(error)}`; }
    finally { sharesBusy = false; }
  }
  async function save() {
    busy = true; message = "";
    try {
      const settings = changes(initial, config);
      const slskd = settings.slskd as Partial<Config["slskd"]> | undefined;
      if (slskd?.enabled && !status?.settings.slskd.baseUrl) slskd.baseUrl = config.slskd.baseUrl;
      // A provider-only patch resets AI-first for legacy clients.
      const aiPatch = settings.lyricsTranslation as Partial<LyricsTranslationConfig> | undefined;
      if (aiPatch?.provider) aiPatch.aiFirst = translation.aiFirst ?? false;
      apply(await call<Status>("save_connections", { update: {
        settings, sessionOnly,
        ...(aiPatch || lyricsTranslationKey || clear.lyricsTranslation ? { aiRevision: status?.aiRevision } : {}),
        ...(slskdKey || clear.slskd ? { slskdApiKey: clear.slskd ? "" : slskdKey } : {}),
        ...(discogsToken || clear.discogs ? { discogsToken: clear.discogs ? "" : discogsToken } : {}),
        ...(lastfmKey || clear.lastfm ? { lastfmApiKey: clear.lastfm ? "" : lastfmKey } : {}),
        ...(acoustidKey || clear.acoustid ? { acoustidApiKey: clear.acoustid ? "" : acoustidKey } : {}),
        ...(setlistfmKey || clear.setlistfm ? { setlistfmApiKey: clear.setlistfm ? "" : setlistfmKey } : {}),
        ...(lyricsTranslationKey || clear.lyricsTranslation ? { lyricsTranslationApiKey: clear.lyricsTranslation ? "" : lyricsTranslationKey } : {}),
      } }));
      slskdKey = ""; discogsToken = ""; lastfmKey = ""; acoustidKey = ""; setlistfmKey = ""; lyricsTranslationKey = ""; clear = {};
      message = "Connections saved.";
    } catch (error) { message = String(error); }
    finally { busy = false; }
  }
  async function importOneTagger() {
    busy = true; message = "";
    try { apply(await call<Status>("import_onetagger_discogs", { sessionOnly })); message = "Discogs token imported from OneTagger."; }
    catch (error) { message = String(error); }
    finally { busy = false; }
  }
  async function test() {
    busy = true;
    try { checks = await call("test_connections"); }
    catch (error) { message = String(error); }
    finally { busy = false; }
  }
  async function guide(url: string) { try { await call("open_external_url", { url }); } catch (error) { message = String(error); } }
  const credentialLabel = (value?: Credential) => value?.error ? "Secure store unavailable — use session-only" : value?.present ? value.sessionOnly ? "Key kept for this session" : "Key saved" : "Not set up";
  const ownModels = $derived(aiTasks.filter(task => config.lyricsTranslation?.taskModels?.[task.key]?.trim()).length);
  function setTaskModel(key: keyof TaskModels, model: string) {
    config.lyricsTranslation!.taskModels = { ...config.lyricsTranslation!.taskModels, [key]: model };
  }
  const translation = $derived(config.lyricsTranslation!);
  const aiFirst = $derived(translation.provider === "googleFree" && translation.aiFirst === true);
  const primaryAI = $derived(aiFirst || (translation.provider ?? "openaiCompatible") === "openaiCompatible");
  const fallback = $derived(aiFirst || translation.provider === "auto");
  const google = "Google Translate (free)", ai = "AI service (may cost money)";
  function chooseService(firstAI: boolean, useFallback: boolean) {
    translation.provider = firstAI ? (useFallback ? "googleFree" : "openaiCompatible") : (useFallback ? "auto" : "googleFree");
    translation.aiFirst = firstAI && useFallback;
  }
  const missingAI = $derived(!translation.baseUrl.trim() ? "Enter the AI API endpoint above."
    : !translationModel(translation) ? "Enter an AI model above."
    : clear.lyricsTranslation || !(lyricsTranslationKey.trim() || status?.lyricsTranslationCredential?.present) ? "Enter an AI API key above." : "");
  const failedChecks = $derived(checks.filter(check => !check.available));
</script>

<SettingsDisclosure class="connection-card" headingId="connections-title" title="Services &amp; API keys">
  <p class="settings-group-hint">Optional services for discovery, summaries and translation.</p>
  <details id="ai-connection"><summary>AI summaries &amp; translation · {credentialLabel(status?.lyricsTranslationCredential)}{config.lyricsTranslation?.enabled ? " · Translation on" : ""}</summary>
    <div class="connection-intro"><p>{matchingIssue ?? status?.aiMatchingError ?? ""} Your AI service may charge for summaries, translations, word explanations, song matching and artist information.</p><InfoPopover label="About AI costs">Summaries work even when lyrics translation is off.</InfoPopover></div>
    <button type="button" onclick={() => { config.lyricsTranslation!.baseUrl = "https://openrouter.ai/api/v1"; config.lyricsTranslation!.model = "openai/gpt-6-luna"; }}>Use OpenRouter · GPT-6 Luna</button>
    <label>API endpoint<input aria-label="AI API endpoint" type="url" autocomplete="url" bind:value={config.lyricsTranslation!.baseUrl} placeholder="https://openrouter.ai/api/v1" /></label>
    <label>Model<input aria-label="AI model" type="text" autocomplete="off" bind:value={config.lyricsTranslation!.model} placeholder="openai/gpt-6-luna" /></label>
    <label>API key<input aria-label="AI API key" type="password" autocomplete="new-password" bind:value={lyricsTranslationKey} placeholder={status?.lyricsTranslationCredential?.present ? "Leave blank to keep saved key" : "Provider API key"} /></label>
    {#if status?.lyricsTranslationCredential?.present}<label class="check"><input type="checkbox" bind:checked={clear.lyricsTranslation} /> Remove saved AI key</label>{/if}
    <details id="ai-task-models"><summary>Models for other tasks{ownModels ? ` · ${ownModels} set` : ""}</summary>
      <small>Prices can vary by model.</small>
      {#each aiTasks as task (task.key)}
        <label>{task.label}<input aria-label={`Model for ${task.label.toLowerCase()}`} type="text" autocomplete="off" maxlength="128" list={task.suggestions.length ? `ai-models-${task.key}` : undefined} value={config.lyricsTranslation!.taskModels?.[task.key] ?? ""} oninput={(event) => setTaskModel(task.key, event.currentTarget.value)} placeholder="Same as main model" /></label>
        {#if task.suggestions.length}<datalist id={`ai-models-${task.key}`}>{#each task.suggestions as model}<option value={model}></option>{/each}</datalist>{/if}
      {/each}
    </details>
    <SettingRow id="ai-artist-texts" label="Write missing artist information with AI" hint="Automatically sending artist and song details to your AI service may cost money." infoLabel="About AI artist information" info="Off until you switch it on. When Track info is open and no source describes the artist, the artist’s name and the song’s title, album, year, genre and label go to the AI service above. Its short text is marked as written by AI, can be wrong, is remembered on this device and used for nothing else. Guests never cause a request."><input type="checkbox" class="setting-switch" role="switch" aria-label="Write missing artist information with AI" checked={config.lyricsTranslation!.artistTexts === "on"} onchange={(event) => { config.lyricsTranslation!.artistTexts = event.currentTarget.checked ? "on" : "off"; }} /></SettingRow>
    <div id="lyrics-translation-connection" class="connection-subsection">
      <h3>Lyrics translation</h3>
      <SettingRow label="Translate lyrics"><input type="checkbox" class="setting-switch" role="switch" bind:checked={config.lyricsTranslation!.enabled} /></SettingRow>
      <SettingRow label="Translation service">
        <SettingChoice label="Translation service" value={primaryAI ? "ai" : "google"}
          options={[{ value: "google", label: google }, { value: "ai", label: ai }]}
          onchange={value => chooseService(value === "ai", fallback)} />
      </SettingRow>
      <SettingRow label="If that fails, use">
        <SettingChoice label="If that fails, use" value={fallback ? "other" : "none"}
          options={[{ value: "none", label: "Nothing" }, { value: "other", label: primaryAI ? google : ai }]}
          onchange={value => chooseService(primaryAI, value === "other")} />
      </SettingRow>
      <small aria-live="polite">{primaryAI
        ? fallback ? "Lyrics go to your AI service, which may cost money, then to Google if AI fails." : "Lyrics go only to your AI service, which may cost money."
        : fallback ? "Lyrics go to Google first, then if needed to your AI service, which may cost money." : "Lyrics go only to Google for free."}
        {#if (primaryAI || fallback) && missingAI}<strong>AI is not connected. {missingAI}</strong>{/if}</small>
      <LanguagePicker label="Translate into" value={config.lyricsTranslation!.targetLanguage} onChange={language=>{config.lyricsTranslation!.targetLanguage=language;}} />
      <LanguagePicker label="Songs already in that language" value={config.lyricsTranslation!.secondLanguage ?? ""} extra={config.lyricsTranslation!.lastLanguage ? `Last used (${languageName(config.lyricsTranslation!.lastLanguage)})` : "Last used"} onChange={language=>{config.lyricsTranslation!.secondLanguage=language || undefined;}} />
    </div>
  </details>
  <details id="soulseek-connection" ontoggle={(event) => { slskdOpen = event.currentTarget.open; if (slskdOpen && status) { void loadShares(); void loadDownloadSettings(); void loadShareMode(); } }}>
    <summary>Soulseek / slskd · {credentialLabel(status?.slskdCredential)}</summary>
    <div class="connection-intro"><p>Search and download from Soulseek through a local slskd service.</p><InfoPopover label="About slskd">Run slskd on this computer as a separate background service. Burrata uses its API and copies completed files from its download folder; you do not need a public server.</InfoPopover></div>
    <SettingRow label="Enable Soulseek search and downloads"><input type="checkbox" class="setting-switch" role="switch" bind:checked={config.slskd.enabled} /></SettingRow>
    <label>slskd address<input aria-label="slskd address" bind:value={config.slskd.baseUrl} placeholder="http://localhost:5030" /></label>
    <details>
      <summary>Advanced download settings</summary>
      <label>Download subfolder<input aria-label="slskd download subfolder" bind:value={config.slskd.downloadSubfolder} placeholder="e.g. burrata/albums" /></label>
      <p>Each batch goes in this relative folder under slskd’s completed downloads. Leave blank to use the root. This does not move incomplete files.</p>
    </details>
    <label>Completed-download folder<input aria-label="slskd completed-download folder" bind:value={config.slskd.downloadsPath} placeholder="Absolute path to slskd’s downloads folder" /></label>
    <label>API key<input aria-label="slskd API key" type="password" autocomplete="off" bind:value={slskdKey} placeholder={status?.slskdCredential.present ? "Leave blank to keep saved key" : "Key from slskd configuration"} /></label>
    <label class="check"><input type="checkbox" bind:checked={clear.slskd} /> Remove saved slskd key</label>
    <section class="slskd-shares" aria-labelledby="slskd-shares-title">
      <h3 id="slskd-shares-title">Folders shared by slskd</h3>
      <p class="sharing-warning">Files in shared folders are visible to other Soulseek users. This includes any folder you add. Share only music you intend to make public; never your home or personal-document folders.</p>
      <p class="share-setup-note">Burrata reads slskd’s configured shares. Use the folder controls below for the managed local service; for a separately configured service, edit its slskd configuration and rescan here.</p>
      {#if sharesLoading}<p role="status">Reading configured shares…</p>
      {:else if slskdSharesStatus?.shares.length}<ul aria-label="Configured shared folders">{#each slskdSharesStatus.shares as share (share.id)}<li><strong>{share.alias || share.localPath || share.remotePath || "Shared folder"}</strong>{#if share.localPath || share.remotePath}<small>{share.localPath ?? share.remotePath}</small>{/if}<small>{share.files} files · {share.directories} folders{#if share.excluded} · exclusions applied{/if}</small>{#if slskdSharesStatus.managed && slskdSharesStatus.canEdit && /^[a-f0-9]{16}$/i.test(share.id)}<button class="remove-share" disabled={sharesBusy} onclick={() => void removeManagedShare(share.id)}>Remove this folder</button>{/if}</li>{/each}</ul>
      {:else}<p class="empty-shares">No shared folders reported by slskd.</p>{/if}
      {#if slskdSharesStatus?.managed && slskdSharesStatus.canEdit}
        <p class="share-setup-note">Choose one music folder at a time. Burrata mounts managed shares read-only for slskd; it does not alter your files.</p>
        <label>Folder path on this computer<input aria-label="Folder path on this computer" type="text" autocomplete="off" bind:value={shareDirectoryPath} placeholder="Absolute path to a music folder" /></label>
        <button disabled={sharesBusy || sharesLoading || !shareDirectoryPath.trim()} onclick={() => void addManagedShare()}>{sharesBusy ? "Adding folder…" : "Add folder to shares"}</button>
      {:else if slskdSharesStatus?.managed && !slskdSharesStatus.canEdit}
        <p class="share-setup-note">Folder changes are unavailable for this managed service. {slskdSharesStatus.guidance}</p>
      {:else}
        <p class="share-setup-note">This slskd service is configured separately. Burrata can list and rescan its shares, but folder changes must be made in slskd configuration.</p>
      {/if}
      <button disabled={sharesBusy || sharesLoading || !status?.settings.slskd.enabled || !status?.slskdCredential.present} onclick={() => void rescanShares()}>{sharesBusy ? "Starting scan…" : "Rescan shares"}</button>
      {#if soulseekShare}
        <fieldset class="share-mode" aria-label="Share on Soulseek" disabled={shareModeBusy}>
          <legend>Share on Soulseek</legend>
          {#each [["off", "Off"], ["library", "Whole library"], ["chosen", "Chosen items"]] as [value, label] (value)}
            <label><input type="radio" name="soulseek-share-mode" {value} checked={soulseekShare.mode === value} onchange={() => void chooseShareMode(value as SoulseekShare["mode"])} /> {label}</label>
          {/each}
          <p class="share-setup-note">{soulseekShare.mode === "off" ? "Burrata sharing is off. Other shared folders may still be public." : `${soulseekShare.linkedFiles} files shared${soulseekShare.mode === "chosen" ? ` (${soulseekShare.chosenTracks} chosen)` : ""}.`} {soulseekShare.guidance}</p>
          {#if shareModeMessage}<p role="status" class="share-setup-note">{shareModeMessage}</p>{/if}
        </fieldset>
      {/if}
      {#if slskdSharesStatus?.guidance}<p class="share-setup-note">{slskdSharesStatus.guidance}</p>{/if}
      {#if slskdSharesStatus?.warning}<p role="status">Could not read the running daemon’s shares: {slskdSharesStatus.warning}</p>{/if}
      {#if sharesMessage}<p role="status">{sharesMessage}</p>{/if}
    </section>
    <details class="slskd-download-details"><summary>Advanced: slskd download behavior</summary>
    <section class="slskd-download-settings" aria-labelledby="slskd-download-settings-title">
      <h3 id="slskd-download-settings-title">Download behavior</h3>
      {#if downloadLoading}<p role="status">Reading download settings…</p>
      {:else if downloadState?.canEdit}
        <p>These settings apply to all downloads managed by this local slskd service. Speed is in KiB/s; leave it blank for no explicit limit.</p>
        <label>Concurrent download slots<input aria-label="Concurrent download slots" type="number" min="1" max="500" step="1" bind:value={downloadDraft.slots} /></label>
        <label>Download speed limit (KiB/s)<input aria-label="Download speed limit (KiB/s)" type="number" min="1" step="1" bind:value={downloadDraft.speedLimitKib} placeholder="No explicit limit" /></label>
        <label>Automatic retry attempts<input aria-label="Automatic retry attempts" type="number" min="1" max="100" step="1" bind:value={downloadDraft.retryAttempts} /></label>
        <label>Initial retry delay (ms)<input aria-label="Initial retry delay (ms)" type="number" min="0" max="3600000" step="100" bind:value={downloadDraft.retryDelayMs} /></label>
        <label>Maximum retry delay (ms)<input aria-label="Maximum retry delay (ms)" type="number" min="0" max="3600000" step="100" bind:value={downloadDraft.retryMaxDelayMs} /></label>
        <label>Partial download handling<SettingChoice label="Partial download handling" value={downloadDraft.partialPolicy} options={[{ value: "resume", label: "Resume partial files" }, { value: "overwrite", label: "Always overwrite partial files" }]} onchange={value => { downloadDraft!.partialPolicy = value as NonNullable<typeof downloadDraft>["partialPolicy"]; }} /></label>
        <p class="share-setup-note">{downloadState.guidance}</p>
        <button disabled={downloadBusy} onclick={() => void saveDownloadSettings()}>{downloadBusy ? "Applying…" : "Apply download settings"}</button>
      {:else if downloadState}
        <p class="share-setup-note">{downloadState.guidance}</p>
        {#if downloadState.settings}<dl>{#each Object.entries(downloadState.settings) as [key, value]}<div><dt>{key}</dt><dd>{value ?? "No explicit limit"}</dd></div>{/each}</dl>{/if}
      {:else}
        <p class="share-setup-note">{downloadMessage || "Enable and connect slskd to inspect its download settings."}</p>
      {/if}
      {#if downloadMessage && downloadState?.canEdit}<p role="status">{downloadMessage}</p>{/if}
    </section>
    </details>
    <button onclick={() => void guide("https://github.com/slskd/slskd#quick-start")}>slskd setup guide ↗︎</button>
  </details>
  <details id="discogs-connection">
    <summary>Discogs · {credentialLabel(status?.discogsCredential)}</summary>
    <div class="connection-intro"><p>Release lookups; a personal token adds catalog search.</p><InfoPopover label="About Discogs">Burrata can look up known public releases with this setting on. A personal token enables Discogs catalog search.</InfoPopover></div>
    <button disabled={busy} onclick={() => void importOneTagger()}>Import token from OneTagger</button>
    <SettingRow label="Use Discogs metadata"><input type="checkbox" class="setting-switch" role="switch" bind:checked={config.discogsEnabled} /></SettingRow>
    <label>Personal token<input aria-label="Discogs token" type="password" autocomplete="off" bind:value={discogsToken} placeholder={status?.discogsCredential.present ? "Leave blank to keep saved token" : "Discogs personal access token"} /></label>
    <label class="check"><input type="checkbox" bind:checked={clear.discogs} /> Remove saved Discogs token</label>
    <button onclick={() => void guide("https://www.discogs.com/settings/developers")}>Get a Discogs token ↗︎</button>
  </details>
  <details id="lastfm-connection">
    <summary>Last.fm · {credentialLabel(status?.lastfmCredential)}</summary>
    <div class="connection-intro"><p>Popularity-ranked tracks on artist pages.</p><InfoPopover label="About Last.fm">MusicBrainz identities and credits work without a key.</InfoPopover></div>
    <SettingRow label="Use Last.fm top tracks"><input type="checkbox" class="setting-switch" role="switch" bind:checked={config.lastfmEnabled} /></SettingRow>
    <label>API key<input aria-label="Last.fm API key" type="password" autocomplete="off" bind:value={lastfmKey} placeholder={status?.lastfmCredential.present ? "Leave blank to keep saved key" : "Last.fm API key"} /></label>
    <label class="check"><input type="checkbox" bind:checked={clear.lastfm} /> Remove saved Last.fm key</label>
    <button onclick={() => void guide("https://www.last.fm/api/account/create")}>Get a Last.fm API key ↗︎</button>
  </details>
  <details id="setlistfm-connection">
    <summary>setlist.fm · {credentialLabel(status?.setlistfmCredential)}</summary>
    <div class="connection-intro"><p>Fills in missing song names on concert recordings.</p><InfoPopover label="About setlist.fm">setlist.fm is a shared list of what bands played. It needs your own free key.</InfoPopover></div>
    <label>API key<input aria-label="setlist.fm API key" type="password" autocomplete="off" bind:value={setlistfmKey} placeholder={status?.setlistfmCredential?.present ? "Leave blank to keep saved key" : "setlist.fm API key"} /></label>
    {#if status?.setlistfmCredential?.present}<label class="check"><input type="checkbox" bind:checked={clear.setlistfm} /> Remove saved setlist.fm key</label>{/if}
    <button onclick={() => void guide("https://www.setlist.fm/settings/api")}>Get a setlist.fm key ↗︎</button>
  </details>
  <details id="acoustid-connection"><summary>AcoustID{status ? ` · ${status.acoustidBuiltinKeyAvailable && !status.acoustidCredential?.present ? "Built-in application key" : credentialLabel(status.acoustidCredential)}` : ""}</summary>
    <div class="connection-intro"><p>Identify new downloads by audio fingerprint.</p><InfoPopover label="About AcoustID">Burrata generates fingerprints locally and looks them up online. {#if status} {status.acoustidBuiltinKeyAvailable ? "This build includes an application key. You can use your own instead." : "Enter an AcoustID application key to enable lookups."}{/if}</InfoPopover></div>
    <SettingRow label="Use AcoustID recognition"><input type="checkbox" class="setting-switch" role="switch" bind:checked={config.acoustidEnabled} /></SettingRow>
    <label>Application key<input aria-label="AcoustID application key" type="password" autocomplete="off" bind:value={acoustidKey} placeholder={status?.acoustidCredential?.present ? "Leave blank to keep saved key" : status?.acoustidBuiltinKeyAvailable ? "Leave blank to use the built-in key" : "AcoustID application key"} /></label>
    {#if status?.acoustidCredential?.present}<label class="check"><input type="checkbox" bind:checked={clear.acoustid} /> Remove saved AcoustID key</label>{/if}
    <button onclick={()=>void guide("https://acoustid.org/webservice")}>Get your own AcoustID key ↗︎</button>
  </details>
  <SettingRow id="credential-session-setting" label="Keep new keys for this session only" infoLabel="About credential storage" info="Keys normally use your operating system’s secure store. Turn this on if it is unavailable. Keys are never saved in the library database.">
    <input type="checkbox" class="setting-switch" role="switch" bind:checked={sessionOnly} />
  </SettingRow>
  <div class="detail-actions"><button class="primary" disabled={busy || !status} onclick={() => void save()}>Save connections</button><button disabled={busy || !status} onclick={() => void test()}>Test saved connections</button></div>
  {#if message}<p role="status">{message}</p>{/if}
  {#if checks.length && !failedChecks.length}<p role="status">All saved connections responded.</p>{/if}
  {#each failedChecks as check}<p class="connection-check-failed">○ {check.provider}: {check.message}</p>{/each}
</SettingsDisclosure>

<style>
  details { margin: 10px 0; padding: 12px; border: 1px solid var(--line); border-radius: var(--preset-corner, 8px); }
  .settings-group-hint { margin: 4px 0 0; font-size: 12px; }
  .connection-intro { display: flex; align-items: center; gap: 8px; }
  .connection-intro p { margin: 8px 0; font-size: 12px; }
  .connection-subsection > small { font-size: var(--settings-hint-size, .75rem); margin-top: 2px; }
  .connection-subsection :global(.setting-row-control > .setting-choice) { white-space: normal; }
  .connection-subsection { margin-top: 14px; padding-top: 10px; border-top: 1px solid var(--line); }
  .connection-subsection h3 { margin: 0; font-size: 13px; }
  .slskd-download-details { padding: 10px 12px; }
  .slskd-download-details > summary { font-size: 12px; }
  .connection-check-failed { color: var(--warning, #d39c45); }
  .detail-actions { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 12px; }
  summary { cursor: pointer; font-weight: 600; }
  p, small { color: var(--muted); line-height: 1.5; }
  label { display: grid; gap: 6px; margin: 12px 0; }
  label.check { display: flex; align-items: center; }
  input:not([type="checkbox"], [type="radio"]) { width: 100%; min-width: 0; }
  small { display: block; margin: 12px 0; }
  .slskd-shares{margin:16px 0 8px;padding:12px;border:1px solid var(--line);border-radius:var(--preset-corner, 8px);background:color-mix(in srgb,var(--surface) 70%,transparent)}
  .slskd-shares h3{margin:0;font-size:14px}
  .sharing-warning{padding:9px 11px;border-left:3px solid var(--warning,#d39c45);background:color-mix(in srgb,var(--warning,#d39c45) 10%,transparent);color:var(--text)!important;font-weight:600}
  .share-setup-note,.empty-shares{font-size:12px}
  .share-mode{display:flex;flex-wrap:wrap;gap:6px 16px;margin:10px 0;padding:8px 10px;border:1px solid var(--line);border-radius:var(--preset-corner, 8px)}.share-mode legend{padding:0 4px;color:var(--muted);font-size:11px;font-weight:650}.share-mode label{display:flex;align-items:center;gap:6px;margin:0}.share-mode p{flex-basis:100%;margin:0}
  .slskd-shares ul{display:grid;gap:7px;margin:10px 0;padding:0;list-style:none}
  .slskd-shares li{display:grid;gap:3px;min-width:0;padding:8px 10px;border-radius:var(--preset-corner, 6px);background:var(--raised)}
  .slskd-shares li strong,.slskd-shares li small{overflow-wrap:anywhere;margin:0}
  .slskd-shares li strong{font-size:12px}.slskd-shares li small{font-size:10px}
  .remove-share{justify-self:start;margin-top:5px;font-size:11px}
  .slskd-download-settings{margin:16px 0 8px;padding:12px;border:1px solid var(--line);border-radius:var(--preset-corner, 8px);background:color-mix(in srgb,var(--surface) 70%,transparent)}
  .slskd-download-settings h3{margin:0;font-size:14px}
  .slskd-download-settings dl{display:grid;grid-template-columns:max-content 1fr;gap:6px 12px;font-size:12px}.slskd-download-settings dl div{display:contents}.slskd-download-settings dt{font-weight:600}.slskd-download-settings dd{margin:0;overflow-wrap:anywhere}
  .sharing-warning::before { content: "▲ "; }
</style>
