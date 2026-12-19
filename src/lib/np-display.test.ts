import { describe, expect, it } from "vitest";
import { loadPartyDisplay, savePartyDisplay, BUILTIN_PRESETS, DEFAULT_NP_DISPLAY, MAX_USER_PRESETS, allPresets, deletePreset, displayConfigsEqual, findPreset, matchingPresetId, normalizeDisplayConfig, parseUserPresets, renamePreset, savePreset, serializeUserPresets, uniquePresetName } from "./np-display";

describe("display config", () => {
  it("fills missing and invalid fields from the defaults", () => {
    expect(normalizeDisplayConfig(null)).toEqual(DEFAULT_NP_DISPLAY);
    expect(normalizeDisplayConfig({ style: "record", pulse: "loud", grid: "yes", gridPlacement: "full" })).toEqual({ ...DEFAULT_NP_DISPLAY, style: "record", gridPlacement: "full" });
  });
  it("built-in presets are complete and distinct", () => {
    const ids = BUILTIN_PRESETS.map(p => p.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const p of BUILTIN_PRESETS) expect(normalizeDisplayConfig(p.config)).toEqual(p.config);
  });
});

describe("presets: save, apply, rename, delete", () => {
  const night = { ...DEFAULT_NP_DISPLAY, background: "black" as const, ring: "subtle" as const };
  it("saves under a unique name and applies the stored config", () => {
    const first = savePreset([], "Night", night, "a1");
    expect(first.saved).toEqual({ id: "a1", name: "Night", config: night });
    const second = savePreset(first.presets, "night", DEFAULT_NP_DISPLAY, "a2");
    expect(second.saved.name).toBe("night 2");
    expect(findPreset(second.presets, "a1")?.config).toEqual(night);
    expect(findPreset(second.presets, "builtin:record")?.name).toBe("Record");
    expect(uniquePresetName("Record", [])).toBe("Record 2");
  });
  it("renames and deletes only saved presets", () => {
    const { presets } = savePreset([], "Night", night, "a1");
    expect(renamePreset(presets, "a1", "  Late   night ")[0]?.name).toBe("Late night");
    expect(renamePreset(presets, "builtin:clean", "x")).toHaveLength(1);
    expect(deletePreset(presets, "builtin:clean")).toHaveLength(1);
    expect(deletePreset(presets, "a1")).toEqual([]);
  });
  it("finds the active preset by config, preferring the remembered one", () => {
    const { presets } = savePreset([], "Same as clean", DEFAULT_NP_DISPLAY, "a1");
    expect(matchingPresetId(DEFAULT_NP_DISPLAY, presets)).toBe("builtin:clean");
    expect(matchingPresetId(DEFAULT_NP_DISPLAY, presets, "a1")).toBe("a1");
    expect(matchingPresetId({ ...DEFAULT_NP_DISPLAY, pulse: "strong", ring: "strong" }, presets)).toBeNull();
    expect(displayConfigsEqual(DEFAULT_NP_DISPLAY, { ...DEFAULT_NP_DISPLAY })).toBe(true);
    expect(allPresets(presets)).toHaveLength(BUILTIN_PRESETS.length + 1);
  });
});

describe("synced setting shape (npDisplayPresets)", () => {
  it("round-trips saved presets as versioned JSON text and omits built-ins", () => {
    const { presets } = savePreset([], "Night", { ...DEFAULT_NP_DISPLAY, style: "record" }, "a1");
    const text = serializeUserPresets([...BUILTIN_PRESETS, ...presets]);
    expect(JSON.parse(text)).toEqual({ v: 1, presets: [{ id: "a1", name: "Night", config: { ...DEFAULT_NP_DISPLAY, style: "record" } }] });
    expect(parseUserPresets(text)).toEqual(presets);
    expect(serializeUserPresets([])).toBe("");
  });
  it("ignores garbage, other versions, duplicate ids, built-in ids and nameless entries; caps the list", () => {
    expect(parseUserPresets("")).toEqual([]);
    expect(parseUserPresets("{nope")).toEqual([]);
    expect(parseUserPresets(JSON.stringify({ v: 2, presets: [{ id: "a", name: "x", config: {} }] }))).toEqual([]);
    const entries = [{ id: "a", name: "One", config: { pulse: "subtle" } }, { id: "a", name: "Dup", config: {} }, { id: "builtin:clean", name: "No", config: {} }, { id: "b", name: "  ", config: {} }, 5, null];
    expect(parseUserPresets(JSON.stringify({ v: 1, presets: entries }))).toEqual([{ id: "a", name: "One", config: { ...DEFAULT_NP_DISPLAY, pulse: "subtle" } }]);
    const many = Array.from({ length: 40 }, (_, i) => ({ id: `p${i}`, name: `N${i}`, config: {} }));
    expect(parseUserPresets(JSON.stringify({ v: 1, presets: many }))).toHaveLength(MAX_USER_PRESETS);
  });
});

describe("party screen look", () => {
  const memory = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) }; };
  it("starts from the Party preset and then remembers its own last config", () => {
    const store = memory();
    expect(loadPartyDisplay(store)).toEqual(BUILTIN_PRESETS.find(p => p.id === "builtin:party")!.config);
    savePartyDisplay(store, { ...DEFAULT_NP_DISPLAY, style: "record", ring: "strong" });
    expect(loadPartyDisplay(store)).toEqual({ ...DEFAULT_NP_DISPLAY, style: "record", ring: "strong" });
    store.setItem("burrata.np-party-display.v1", "{bad");
    expect(loadPartyDisplay(store).gridPlacement).toBe("full");
  });
});
