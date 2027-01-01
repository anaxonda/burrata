// @vitest-environment jsdom
// @ts-expect-error Exercise Svelte's browser runtime in jsdom.
import { mount, tick, unmount } from "../node_modules/svelte/src/index-client.js";
import { afterEach, describe, expect, it, vi } from "vitest";

const { callMock } = vi.hoisted(() => ({ callMock: vi.fn() }));
vi.mock("./lib/api", () => ({ call: callMock, desktop: () => true }));
// @ts-expect-error Match the browser runtime used by the direct import above.
vi.mock("svelte", async () => await import("../node_modules/svelte/src/index-client.js"));
import ConnectionsSetup from "./ConnectionsSetup.svelte";

const status = {
  settings: { slskd: { enabled: true, baseUrl: "http://localhost:5030", downloadsPath: "/downloads" }, discogsEnabled: false, lastfmEnabled: false, acoustidEnabled: false },
  slskdCredential: { present: true, sessionOnly: false }, discogsCredential: { present: false, sessionOnly: false }, lastfmCredential: { present: false, sessionOnly: false },
};
const managedDownloadSettings = { slots: 32, speedLimitKib: null, retryAttempts: 3, retryDelayMs: 5000, retryMaxDelayMs: 60000, partialPolicy: "resume" as const };
let destroy: (() => void) | undefined;
import { answerConfirm } from "./lib/confirm.svelte";
import { pickChoice } from "./test-choice";
afterEach(() => { destroy?.(); destroy = undefined; document.body.innerHTML = ""; callMock.mockReset(); });
async function openSoulseek(target: HTMLElement) {
  const details = [...target.querySelectorAll('details')].find(item => item.querySelector('summary')?.textContent?.startsWith('Soulseek'))!;
  details.open = true; details.dispatchEvent(new Event('toggle')); await settle();
}
async function settle() { for (let i = 0; i < 8; i++) await Promise.resolve(); await tick(); }
function render() {
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(ConnectionsSetup, { target });
  destroy = () => unmount(instance);
  return target;
}

const google = "Google Translate (free)", ai = "AI service (may cost money)";
function translationChoices(target: HTMLElement) {
  target.querySelector<HTMLDetailsElement>("#ai-connection")!.open = true;
  const section = target.querySelector("#lyrics-translation-connection")!;
  expect(section.querySelector('input[type="radio"]')).toBeNull();
  const choices = section.querySelectorAll<HTMLButtonElement>(".setting-row .setting-choice");
  expect(choices).toHaveLength(2);
  return choices;
}
async function selectChoice(button: HTMLButtonElement, label: string) {
  button.click(); await settle();
  const option = [...document.querySelectorAll<HTMLButtonElement>("button[data-action]")].find(item => item.textContent?.trim() === label);
  expect(option).toBeDefined();
  option!.click(); await settle();
}

it("shows the saved Last.fm check result with its Pro requirement", async () => {
  const message = "Reading Last.fm catalog and chart data requires active Last.fm Pro on the account that owns the API key.";
  callMock.mockImplementation(async command => command === "test_connections"
    ? [{ provider: "lastfm", available: false, message }]
    : { ...status, settings: { ...status.settings, lastfmEnabled: true } });
  const target = render(); await settle();
  const check = [...target.querySelectorAll<HTMLButtonElement>("button")]
    .find(button => button.textContent === "Test saved connections")!;
  check.click(); await settle();
  expect(callMock).toHaveBeenCalledWith("test_connections");
  expect(target.querySelector(".connection-check-failed")?.textContent).toContain(message);
  expect(target.textContent).not.toContain("rejected the API key");
});

describe("ConnectionsSetup AcoustID status", () => {
  it("waits for connection status before showing whether a key is available", async () => {
    let resolveStatus!: (value: typeof status & { acoustidBuiltinKeyAvailable: boolean }) => void;
    callMock.mockReturnValue(new Promise(resolve => { resolveStatus = resolve; }));
    const target = render(); await settle();
    const summary = target.querySelector("#acoustid-connection summary");
    expect(summary?.textContent?.trim()).toBe("AcoustID");
    resolveStatus({ ...status, acoustidBuiltinKeyAvailable: true });
    await settle();
    expect(summary?.textContent).toContain("AcoustID · Built-in application key");
  });

  it("labels a project-supplied application key without claiming a user key was saved", async () => {
    callMock.mockImplementation(async (command: string) => command === "get_connections"
      ? { ...status, acoustidBuiltinKeyAvailable: true, acoustidCredential: { present: false, sessionOnly: false } }
      : {});
    const target = render(); await settle();
    expect(target.querySelector("#acoustid-connection summary")?.textContent).toContain("AcoustID · Built-in application key");
  });
});

describe("ConnectionsSetup Soulseek shares", () => {
  it("saves only the Discogs edit when an AI key arrives while the form is open", async () => {
    const lyricsTranslation = { enabled: true, artistTexts: "on", provider: "auto", baseUrl: "https://openrouter.ai/api/v1", model: "openai/gpt-6-luna", targetLanguage: "en" };
    let current = { ...status, aiRevision: "before", settings: { ...status.settings, lyricsTranslation } };
    callMock.mockImplementation(async () => current);
    const target = render(); await settle();
    current = { ...current, aiRevision: "after", settings: { ...current.settings, lyricsTranslation: { ...lyricsTranslation, enabled: false, artistTexts: "off" } } };
    target.querySelector<HTMLInputElement>("#discogs-connection input")!.click();
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    expect(callMock).toHaveBeenCalledWith("save_connections", { update: { settings: { discogsEnabled: true }, sessionOnly: false } });
    expect(target.querySelector<HTMLInputElement>("#ai-artist-texts input")!.checked).toBe(false);
    expect(target.querySelector<HTMLInputElement>("#lyrics-translation-connection input")!.checked).toBe(false);
  });

  it("saves the advanced Soulseek download subfolder with connection settings", async () => {
    callMock.mockImplementation(async (command: string) => {
      if (command === "get_connections" || command === "save_connections") return status;
      return { managed: false, canEdit: false, guidance: "Separate service", shares: [] };
    });
    const target = render(); await settle(); await openSoulseek(target);
    const input = target.querySelector<HTMLInputElement>('[aria-label="slskd download subfolder"]')!;
    expect(input.value).toBe("");
    input.value = "test/albums";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    const save = callMock.mock.calls.find(([command]) => command === "save_connections");
    expect(save?.[1].update.settings.slskd.downloadSubfolder).toBe("test/albums");
  });

  it("keeps a model per task under the one AI connection", async () => {
    let saveUpdate: any;
    const configured = { ...status, aiRevision: "loaded", contextLookupAvailable: true, lyricsTranslationCredential: { present: true, sessionOnly: false },
      settings: { ...status.settings, lyricsTranslation: { enabled: false, baseUrl: "https://ai.example/v1", model: "main", targetLanguage: "en",
        taskModels: { lyricsTranslation: "", wordExplanations: "", songMatching: "", information: "" }, artistTexts: "auto" } } };
    callMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_connections") return configured;
      if (command === "save_connections") {
        saveUpdate = args.update;
        const ai = configured.settings.lyricsTranslation;
        const patch = saveUpdate.settings.lyricsTranslation;
        return { ...configured, settings: { ...configured.settings, lyricsTranslation: { ...ai, ...patch, taskModels: { ...ai.taskModels, ...patch.taskModels } } } };
      }
      return undefined;
    });
    const target = render(); await settle();
    expect(target.querySelector("#ai-task-models summary")!.textContent).toBe("Models for other tasks");
    const matching = target.querySelector<HTMLInputElement>('[aria-label="Model for song matching"]')!;
    expect(matching.placeholder).toBe("Same as main model");
    matching.value = "openai/gpt-6.2-sol"; matching.dispatchEvent(new Event("input", { bubbles: true }));
    // A connection alone sends nothing about artists: "auto" of an earlier build counts as off.
    const texts = target.querySelector<HTMLInputElement>("#ai-artist-texts input")!;
    expect(texts.checked).toBe(false);
    texts.click(); await settle();
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    expect(saveUpdate.aiRevision).toBe("loaded");
    expect(saveUpdate.settings.lyricsTranslation).toEqual({ artistTexts: "on", taskModels: { songMatching: "openai/gpt-6.2-sol" } });
    expect(target.querySelector("#ai-task-models summary")!.textContent).toBe("Models for other tasks · 1 set");
  });

  it("stores translation configuration separately from the key and supports session-only credentials", async () => {
    const configured = {
      ...status,
      settings: { ...status.settings, lyricsTranslation: { enabled: false, baseUrl: "https://api.openai.com/v1", model: "", targetLanguage: "en", lastLanguage: "fr" } },
      lyricsTranslationCredential: { present: false, sessionOnly: false },
    };
    let saveUpdate: any;
    callMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_connections") return configured;
      if (command === "get_slskd_shares") return { managed: false, canEdit: false, guidance: "Separate service", shares: [] };
      if (command === "get_managed_slskd_download_settings") return { managed: false, canEdit: false, settings: null, guidance: "Separate service" };
      if (command === "save_connections") {
        saveUpdate = args.update;
        return { ...configured, lyricsTranslationCredential: { present: true, sessionOnly: true } };
      }
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(); await settle();
    const enabled = target.querySelector<HTMLInputElement>('#lyrics-translation-connection input[type="checkbox"]')!;
    enabled.checked = true; enabled.dispatchEvent(new Event("change", { bubbles: true }));
    const endpoint = target.querySelector<HTMLInputElement>('[aria-label="AI API endpoint"]')!;
    endpoint.value = "https://translator.example/v1"; endpoint.dispatchEvent(new Event("input", { bubbles: true }));
    const model = target.querySelector<HTMLInputElement>('[aria-label="AI model"]')!;
    model.value = "synthetic-model"; model.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLButtonElement>('[aria-label="Translate into"]')!.click(); await settle();
    const language = target.querySelector<HTMLInputElement>('[aria-label="Search translation languages"]')!;
    language.value = "Spanish"; language.dispatchEvent(new Event("input", { bubbles: true }));await settle();
    target.querySelector<HTMLButtonElement>('[role="option"]')!.click();await settle();
    const second = target.querySelector<HTMLButtonElement>('[aria-label="Songs already in that language"]')!;
    expect(second.textContent).toContain("Last used (French)");
    second.click(); await settle();
    [...target.querySelectorAll<HTMLButtonElement>('[role="option"]')].find(option => option.textContent!.includes("Swedish"))!.click(); await settle();
    const key = target.querySelector<HTMLInputElement>('[aria-label="AI API key"]')!;
    key.value = "synthetic-secret"; key.dispatchEvent(new Event("input", { bubbles: true }));
    target.querySelector<HTMLInputElement>("#credential-session-setting input")!.click();
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    expect(saveUpdate.settings.lyricsTranslation).toEqual({ enabled: true, baseUrl: "https://translator.example/v1", model: "synthetic-model", targetLanguage: "es", secondLanguage: "sv" });
    expect(saveUpdate.lyricsTranslationApiKey).toBe("synthetic-secret");
    expect(JSON.stringify(saveUpdate.settings)).not.toContain("synthetic-secret");
    expect(saveUpdate.sessionOnly).toBe(true);
  });

  it.each([
    ["googleFree", false, google, "Nothing", "only to Google"],
    ["auto", false, google, ai, "Google first"],
    ["openaiCompatible", false, ai, "Nothing", "only to your AI service"],
    ["googleFree", true, ai, google, "then to Google"],
  ] as const)("omits unchanged %s with aiFirst=%s", async (provider, aiFirst, primary, fallback, hint) => {
    const settings = { ...status.settings, lyricsTranslation: { enabled: true, provider, aiFirst, baseUrl: "https://ai.example", model: "main", targetLanguage: "en" } };
    let saved: any;
    callMock.mockImplementation(async (command, args) => {
      if (command === "save_connections") saved = args.update.settings;
      return { ...status, settings };
    });
    const target = render(); await settle();
    const [service, backup] = translationChoices(target);
    expect(service.getAttribute("aria-label")).toBe(`Translation service: ${primary}`);
    expect(backup.getAttribute("aria-label")).toBe(`If that fails, use: ${fallback}`);
    expect(target.textContent).toContain(hint);
    expect(target.querySelector("#ai-artist-texts .setting-row-text")?.textContent).toContain("Automatically sending artist and song details to your AI service may cost money.");
    expect(target.textContent?.includes("AI is not connected. Enter an AI API key above.")).toBe(primary === ai || fallback === ai);
    const other = primary === ai ? google : ai;
    await selectChoice(service, other);
    expect(backup.textContent).toContain(fallback === "Nothing" ? "Nothing" : primary);
    await selectChoice(service, primary);
    await selectChoice(backup, fallback === "Nothing" ? other : "Nothing");
    await selectChoice(backup, fallback);
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    expect(saved).toEqual({});
  });

  it("saves keyless Google translation without requiring or sending an API key", async () => {
    let saveUpdate: any;
    callMock.mockImplementation(async (command: string, args?: any) => {
      if (command === "get_connections") return { ...status, settings: { ...status.settings, lyricsTranslation: { enabled: false, targetLanguage: "en", baseUrl: "", model: "" } } };
      if (command === "get_slskd_shares") return { managed: false, canEdit: false, shares: [], guidance: "Separate service" };
      if (command === "get_managed_slskd_download_settings") return { managed: false, canEdit: false, settings: null, guidance: "Separate service" };
      if (command === "save_connections") { saveUpdate = args.update; return { ...status, lyricsTranslationCredential: { present: false, sessionOnly: false } }; }
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(); await settle();
    const [service, backup] = translationChoices(target);
    expect(service.textContent).toContain(ai);
    expect(backup.textContent).toContain("Nothing");
    expect(target.textContent).toContain("AI is not connected. Enter the AI API endpoint above.");
    await selectChoice(backup, google);
    expect(backup.textContent).toContain(google);
    await selectChoice(service, google);
    expect(backup.textContent).toContain(ai);
    await selectChoice(backup, "Nothing");
    expect(target.textContent).toContain("Lyrics go only to Google for free.");
    expect(target.querySelector('[aria-label="AI API key"]')).not.toBeNull();
    expect(target.querySelector('[aria-label="AI API endpoint"]')).not.toBeNull();
    target.querySelector<HTMLInputElement>('#lyrics-translation-connection input[type="checkbox"]')!.click();
    target.querySelector<HTMLButtonElement>(".detail-actions button.primary")!.click(); await settle();
    expect(saveUpdate.settings.lyricsTranslation).toMatchObject({ provider: "googleFree", enabled: true });
    expect(saveUpdate.lyricsTranslationApiKey).toBeUndefined();
  });

  it("shares on Soulseek only when chosen, as hard links, and defaults to off", async () => {
    const off = { mode: "off", chosenTracks: 0, linkedFiles: 0, managed: true, sharedWithSoulseek: false, guidance: "Only the files you chose are shared." };
    callMock.mockImplementation(async (command: string, args?: { mode?: string }) => {
      if (command === "get_connections") return status;
      if (command === "get_slskd_shares") return { managed: true, canEdit: true, guidance: "Managed", shares: [] };
      if (command === "get_managed_slskd_download_settings") return { managed: true, canEdit: true, settings: managedDownloadSettings, guidance: "" };
      if (command === "get_soulseek_share") return off;
      if (command === "set_soulseek_share") return { ...off, mode: args?.mode, linkedFiles: 12, sharedWithSoulseek: true };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(); await settle(); await openSoulseek(target);
    const radios = () => [...target.querySelectorAll<HTMLInputElement>('input[name="soulseek-share-mode"]')];
    const style = document.createElement("style");
    style.textContent = (await import("./ConnectionsSetup.svelte?raw")).default.split("<style>")[1].split("</style>")[0];
    document.body.append(style);
    for (const radio of radios()) expect(getComputedStyle(radio).width).not.toBe("100%");
    expect(radios().map(radio => radio.checked)).toEqual([true, false, false]);
    expect(target.textContent).toContain("Burrata sharing is off. Other shared folders may still be public.");
    expect(callMock).not.toHaveBeenCalledWith("set_soulseek_share", expect.anything());
    radios()[1]!.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    expect(callMock).toHaveBeenCalledWith("set_soulseek_share", { mode: "library" });
    expect(target.textContent).toContain("12 files shared");
  });

  it("shows managed shares and warns before explicit add/remove actions", async () => {
    const managed = { managed: true, canEdit: true, guidance: "Managed service", shares: [{ id: "0123456789abcdef", directory: "/music/public", localPath: "/music/public", remotePath: "/burrata-shares/0123456789abcdef", alias: "Public music", files: 42, directories: 3, excluded: false }] };
    callMock.mockImplementation(async (command: string) => {
      if (command === "get_connections") return status;
      if (command === "get_slskd_shares") return managed;
      if (command === "get_managed_slskd_download_settings") return { managed: true, canEdit: true, settings: managedDownloadSettings, guidance: "Applying changes restarts the managed slskd service; active transfers may be interrupted." };
      if (command === "add_managed_slskd_share") return { ...managed, shares: [...managed.shares, { id: "fedcba9876543210", directory: "/music/new", localPath: "/music/new", remotePath: "/burrata-shares/fedcba9876543210", alias: "new", files: 3, directories: 0, excluded: false }] };
      if (command === "remove_managed_slskd_share") return { ...managed, shares: [] };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(); await settle(); await openSoulseek(target);
    expect(target.textContent).toContain("Folders shared by slskd");
    expect(target.textContent).toContain("Public music");
    expect(target.textContent).toContain("/music/public");
    expect(target.textContent).toContain("Files in shared folders are visible to other Soulseek users.");
    expect(target.textContent).toContain("never your home or personal-document folders");
    expect(target.querySelector<HTMLInputElement>('[aria-label="slskd API key"]')?.type).toBe("password");
    const pathInput = target.querySelector<HTMLInputElement>('[aria-label="Folder path on this computer"]')!;
    pathInput.value = "/music/new"; pathInput.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    expect(target.querySelectorAll(".sharing-warning")).toHaveLength(1);
    const warning = [...target.querySelectorAll(".sharing-warning")].find((node) => node.textContent?.includes("This includes any folder you add"))!;
    const add = target.querySelector<HTMLButtonElement>('[aria-label="Folder path on this computer"]')?.closest("section")?.querySelector<HTMLButtonElement>('button:not(.remove-share)');
    expect(warning.compareDocumentPosition(add!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    add!.click(); await settle();
    expect(callMock).toHaveBeenCalledWith("add_managed_slskd_share", { directoryPath: "/music/new" });
    expect(target.textContent).toContain("new");
    target.querySelector<HTMLButtonElement>(".remove-share")!.click(); await settle();
    answerConfirm(true); await settle();
    expect(callMock).toHaveBeenCalledWith("remove_managed_slskd_share", { shareId: "0123456789abcdef" });
  });

  it("keeps separately configured slskd read-only and permits an explicit rescan", async () => {
    callMock.mockImplementation(async (command: string) => command === "get_connections" ? {
      ...status,
    } : command === "get_slskd_shares" ? ({ managed: false, canEdit: false, guidance: "Edit shares in slskd", shares: [] }) : command === "get_managed_slskd_download_settings" ? ({ managed: false, canEdit: false, settings: null, guidance: "Download settings are read-only for this separately configured slskd service." }) : command === "rescan_slskd_shares" ? ({ managed: false, canEdit: false, guidance: "Edit shares in slskd", shares: [] }) : []);
    const target = render(); await settle(); await openSoulseek(target);
    expect(callMock).toHaveBeenCalledWith("get_slskd_shares");
    expect(target.textContent).toContain("No shared folders reported by slskd.");
    expect(target.querySelector<HTMLInputElement>('[aria-label="slskd API key"]')?.type).toBe("password");
    expect(target.querySelector('[aria-label="Folder path on this computer"]')).toBeNull();
    target.querySelector<HTMLButtonElement>(".slskd-shares button")!.click(); await settle();
    expect(callMock).toHaveBeenCalledWith("rescan_slskd_shares");
  });

  it("loads managed controls, submits typed settings, and explains the restart", async () => {
    const managed = { managed: true, canEdit: true, settings: managedDownloadSettings, guidance: "Applying changes restarts the managed slskd service; active transfers may be interrupted." };
    const saved = { ...managed, settings: { ...managedDownloadSettings, slots: 24, retryAttempts: 5, partialPolicy: "overwrite" as const }, guidance: "Settings applied. The managed slskd service restarted; active transfers may have been interrupted." };
    callMock.mockImplementation(async (command: string) => {
      if (command === "get_connections") return status;
      if (command === "get_slskd_shares") return { managed: true, canEdit: true, shares: [], guidance: "Managed service" };
      if (command === "get_managed_slskd_download_settings") return managed;
      if (command === "save_managed_slskd_download_settings") return saved;
      throw new Error(`Unexpected command ${command}`);
    });

    const target = render(); await settle(); await openSoulseek(target);
    expect(callMock).toHaveBeenCalledWith("get_managed_slskd_download_settings");
    expect(target.querySelector<HTMLInputElement>('[aria-label="Concurrent download slots"]')?.value).toBe("32");
    expect(target.textContent).toContain("Applying changes restarts the managed slskd service");

    const slots = target.querySelector<HTMLInputElement>('[aria-label="Concurrent download slots"]')!;
    slots.value = "24"; slots.dispatchEvent(new Event("input", { bubbles: true }));
    const attempts = target.querySelector<HTMLInputElement>('[aria-label="Automatic retry attempts"]')!;
    attempts.value = "5"; attempts.dispatchEvent(new Event("input", { bubbles: true }));
    await pickChoice(target.querySelector<HTMLButtonElement>('[aria-label^="Partial download handling"]')!, "Always overwrite", settle);
    [...target.querySelectorAll<HTMLButtonElement>(".slskd-download-settings button")].find(button => button.textContent === "Apply download settings")!.click(); await settle();

    expect(callMock).toHaveBeenCalledWith("save_managed_slskd_download_settings", { settings: {
      slots: 24, speedLimitKib: null, retryAttempts: 5, retryDelayMs: 5000, retryMaxDelayMs: 60000, partialPolicy: "overwrite",
    } });
    expect(target.textContent).toContain("managed slskd service restarted");
  });

  it("keeps download settings read-only for a separately configured daemon", async () => {
    callMock.mockImplementation(async (command: string) => {
      if (command === "get_connections") return status;
      if (command === "get_slskd_shares") return { managed: false, canEdit: false, shares: [], guidance: "Edit shares in slskd" };
      if (command === "get_managed_slskd_download_settings") return { managed: false, canEdit: false, settings: null, guidance: "Download settings are read-only for this separately configured slskd service." };
      throw new Error(`Unexpected command ${command}`);
    });
    const target = render(); await settle(); await openSoulseek(target);
    expect(target.textContent).toContain("Download settings are read-only for this separately configured slskd service.");
    expect(target.querySelector('[aria-label="Concurrent download slots"]')).toBeNull();
    expect([...target.querySelectorAll("button")].some((button) => button.textContent?.includes("Apply download settings"))).toBe(false);
    expect(callMock.mock.calls.some(([command]) => command === "save_managed_slskd_download_settings")).toBe(false);
  });
});

it("loads nondefault managed values and refreshes from the raw apply response without clone errors",async()=>{
  const initial={slots:17,speedLimitKib:2048,retryAttempts:7,retryDelayMs:9000,retryMaxDelayMs:36000,partialPolicy:"overwrite" as const};
  const refreshed={...initial,slots:18,speedLimitKib:1024};
  callMock.mockImplementation(async(command:string)=>{
    if(command==="get_connections")return status;
    if(command==="get_slskd_shares")return{managed:true,canEdit:true,shares:[],guidance:"Managed service"};
    if(command==="get_managed_slskd_download_settings")return{managed:true,canEdit:true,settings:initial,guidance:"Current settings"};
    if(command==="save_managed_slskd_download_settings")return{managed:true,canEdit:true,settings:refreshed,guidance:"Applied settings"};
    throw new Error(`Unexpected command ${command}`);
  });
  const target=render();await settle();await openSoulseek(target);
  expect(target.querySelector<HTMLInputElement>('[aria-label="Concurrent download slots"]')?.value).toBe("17");
  expect(target.querySelector<HTMLInputElement>('[aria-label="Download speed limit (KiB/s)"]')?.value).toBe("2048");
  expect(target.querySelector<HTMLInputElement>('[aria-label="Automatic retry attempts"]')?.value).toBe("7");
  expect(target.textContent).not.toMatch(/Could not read download settings|DataCloneError|cannot be cloned/);
  [...target.querySelectorAll<HTMLButtonElement>(".slskd-download-settings button")].find(button => button.textContent === "Apply download settings")!.click();await settle();
  expect(callMock).toHaveBeenCalledWith("save_managed_slskd_download_settings",{settings:initial});
  expect(target.querySelector<HTMLInputElement>('[aria-label="Concurrent download slots"]')?.value).toBe("18");
  expect(target.querySelector<HTMLInputElement>('[aria-label="Download speed limit (KiB/s)"]')?.value).toBe("1024");
  expect(target.textContent).toContain("Applied settings");expect(target.textContent).not.toMatch(/DataCloneError|cannot be cloned/);
});

it("does not load Soulseek services when the section is closed", async () => {
  callMock.mockResolvedValue(status);
  render(); await settle();
  expect(callMock.mock.calls.map(([command]) => command)).toEqual(["get_connections"]);
});

it("shows a matching refusal beside the AI connection", async () => {
  const aiMatchingError = "AI matching couldn't help: your AI key is out of credit or has reached its limit.";
  callMock.mockResolvedValue({...status, aiMatchingError});
  const target = render();
  await settle();
  expect(target.querySelector("#ai-connection .connection-intro")?.textContent).toContain(aiMatchingError);
});
