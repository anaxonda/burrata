/**
 * Now Playing display configuration and presets. One config object holds everything the Display menu changes: background, cover style,
 * beat effects, layout. A preset is a named config. Saved presets are one JSON text in the synced setting `npDisplayPresets`
 * (shared by linked devices); which preset is active stays per device (local storage), and the party screen remembers its own.
 */
import { parseSpinSpeed, type SpinSpeed, parseBeatStrength, parseBackgroundMovement, parseGridPlacement, parseGridVertical, parseArtworkBackground, parseArtworkStyle,
  type ArtworkBackground, type ArtworkStyle, type BackgroundMovement, type BeatStrength, type GridPlacement, type GridVertical } from "./np-appearance";

export interface NpDisplayConfig {
  background: ArtworkBackground;
  movement: BackgroundMovement;
  style: ArtworkStyle;
  recordLabel: "none" | "cover";
  /** Record cover only: still, 33⅓ rpm, one turn every two bars, per bar or per beat. */
  spinSpeed: SpinSpeed;
  /** Beat grid instead of the playback bar. */
  grid: boolean;
  gridPlacement: GridPlacement;
  gridVertical: GridVertical;
  pulse: BeatStrength;
  ring: BeatStrength;
  /** Artwork and lyrics side by side (wide desktop windows only). */
  sideBySide: boolean;
  /** Keep a slim seek line when the controls hide. */
  slimKeep: boolean;
}

export const DEFAULT_NP_DISPLAY: NpDisplayConfig = {
  background: "ambient", movement: "drift", style: "square", recordLabel: "none", spinSpeed: "record",
  grid: false, gridPlacement: "bar", gridVertical: "bottom", pulse: "off", ring: "off", sideBySide: false, slimKeep: true,
};

/** Any stored or pasted value becomes a complete, valid config (unknown or missing fields fall back to the defaults). */
export function normalizeDisplayConfig(value: unknown): NpDisplayConfig {
  const v = (value && typeof value === "object" ? value : {}) as Record<string, unknown>;
  const str = (x: unknown) => (typeof x === "string" ? x : null);
  const bool = (x: unknown, fallback: boolean) => (typeof x === "boolean" ? x : fallback);
  const d = DEFAULT_NP_DISPLAY;
  return {
    background: parseArtworkBackground(str(v.background)),
    movement: parseBackgroundMovement(str(v.movement)),
    style: parseArtworkStyle(str(v.style)),
    recordLabel: v.recordLabel === "cover" ? "cover" : "none",
    spinSpeed: parseSpinSpeed(str(v.spinSpeed)),
    grid: bool(v.grid, d.grid),
    gridPlacement: parseGridPlacement(str(v.gridPlacement)),
    gridVertical: parseGridVertical(str(v.gridVertical)),
    pulse: parseBeatStrength(str(v.pulse)),
    ring: parseBeatStrength(str(v.ring)),
    sideBySide: bool(v.sideBySide, d.sideBySide),
    slimKeep: bool(v.slimKeep, d.slimKeep),
  };
}
export const displayConfigsEqual = (a: NpDisplayConfig, b: NpDisplayConfig) => JSON.stringify(normalizeDisplayConfig(a)) === JSON.stringify(normalizeDisplayConfig(b));

export interface NpPreset { id: string; name: string; config: NpDisplayConfig; builtin?: boolean }

export const BUILTIN_PRESETS: readonly NpPreset[] = [
  { id: "builtin:clean", name: "Clean", builtin: true, config: { ...DEFAULT_NP_DISPLAY } },
  { id: "builtin:ambient", name: "Ambient", builtin: true, config: { ...DEFAULT_NP_DISPLAY, movement: "lively", pulse: "subtle" } },
  { id: "builtin:record", name: "Record", builtin: true, config: { ...DEFAULT_NP_DISPLAY, style: "record" } },
  { id: "builtin:beat-grid", name: "Beat grid", builtin: true, config: { ...DEFAULT_NP_DISPLAY, grid: true, gridPlacement: "across", ring: "subtle" } },
  { id: "builtin:party", name: "Party", builtin: true, config: { ...DEFAULT_NP_DISPLAY, movement: "lively", pulse: "subtle", ring: "strong", grid: true, gridPlacement: "full", gridVertical: "bottom" } },
  { id: "builtin:black", name: "Black", builtin: true, config: { ...DEFAULT_NP_DISPLAY, background: "black", movement: "still" } },
];

export const MAX_USER_PRESETS = 24;
export const MAX_PRESET_NAME = 40;
export const activePresetKey = "burrata.np-active-preset.v1";
export const partyPresetKey = "burrata.np-party-preset.v1";
/** Shape of the synced setting: `{ v: 1, presets: [{ id, name, config }] }` serialised as JSON text. */
export const PRESETS_VERSION = 1;

export const cleanPresetName = (name: string) => name.replace(/\s+/g, " ").trim().slice(0, MAX_PRESET_NAME);

/** Reads the synced setting text; garbage, wrong versions and bad entries are dropped, never thrown. */
export function parseUserPresets(text: string | null | undefined): NpPreset[] {
  if (!text) return [];
  let raw: unknown;
  try { raw = JSON.parse(text); } catch { return []; }
  const list = raw && typeof raw === "object" && (raw as { v?: unknown }).v === PRESETS_VERSION ? (raw as { presets?: unknown }).presets : null;
  if (!Array.isArray(list)) return [];
  const seen = new Set<string>(), out: NpPreset[] = [];
  for (const item of list) {
    if (!item || typeof item !== "object") continue;
    const { id, name, config } = item as Record<string, unknown>;
    const clean = typeof name === "string" ? cleanPresetName(name) : "";
    if (typeof id !== "string" || !id || id.length > 64 || id.startsWith("builtin:") || seen.has(id) || !clean) continue;
    seen.add(id);
    out.push({ id, name: clean, config: normalizeDisplayConfig(config) });
    if (out.length >= MAX_USER_PRESETS) break;
  }
  return out;
}
export function serializeUserPresets(presets: readonly NpPreset[]): string {
  const user = presets.filter(p => !p.builtin).slice(0, MAX_USER_PRESETS).map(p => ({ id: p.id, name: cleanPresetName(p.name), config: normalizeDisplayConfig(p.config) }));
  return user.length ? JSON.stringify({ v: PRESETS_VERSION, presets: user }) : "";
}
/** A name not used yet (case-insensitive) among built-in and saved presets: "Night", "Night 2", ... */
export function uniquePresetName(name: string, presets: readonly NpPreset[], exceptId?: string): string {
  const base = cleanPresetName(name) || "My preset";
  const taken = new Set([...BUILTIN_PRESETS, ...presets].filter(p => p.id !== exceptId).map(p => p.name.toLowerCase()));
  if (!taken.has(base.toLowerCase())) return base;
  for (let n = 2; n < 100; n++) { const candidate = `${base.slice(0, MAX_PRESET_NAME - 3)} ${n}`; if (!taken.has(candidate.toLowerCase())) return candidate; }
  return base;
}
export function newPresetId(now = Date.now(), random = Math.random()): string { return `p${now.toString(36)}${Math.floor(random * 36 ** 4).toString(36)}`; }
export function savePreset(presets: readonly NpPreset[], name: string, config: NpDisplayConfig, id = newPresetId()): { presets: NpPreset[]; saved: NpPreset } {
  const saved: NpPreset = { id, name: uniquePresetName(name, presets), config: normalizeDisplayConfig(config) };
  return { presets: [...presets.filter(p => !p.builtin), saved].slice(-MAX_USER_PRESETS), saved };
}
export function renamePreset(presets: readonly NpPreset[], id: string, name: string): NpPreset[] {
  return presets.filter(p => !p.builtin).map(p => (p.id === id ? { ...p, name: uniquePresetName(name, presets, id) } : p));
}
export function deletePreset(presets: readonly NpPreset[], id: string): NpPreset[] { return presets.filter(p => !p.builtin && p.id !== id); }
export const allPresets = (user: readonly NpPreset[]): NpPreset[] => [...BUILTIN_PRESETS, ...user];
export function findPreset(user: readonly NpPreset[], id: string | null | undefined): NpPreset | null { return id ? allPresets(user).find(p => p.id === id) ?? null : null; }
/** The preset whose config equals the current one ("Custom" when none does); the remembered one wins when several match. */
export function matchingPresetId(config: NpDisplayConfig, user: readonly NpPreset[], preferId?: string | null): string | null {
  const all = allPresets(user);
  const preferred = preferId ? all.find(p => p.id === preferId && displayConfigsEqual(p.config, config)) : null;
  return (preferred ?? all.find(p => displayConfigsEqual(p.config, config)))?.id ?? null;
}

/** The party screen remembers its own last look (a full config, not a preset id: presets can be renamed or deleted meanwhile). */
export const partyDisplayKey = "burrata.np-party-display.v1";
export function loadPartyDisplay(storage: Pick<Storage, "getItem">): NpDisplayConfig {
  try { const text = storage.getItem(partyDisplayKey); if (text) return normalizeDisplayConfig(JSON.parse(text)); } catch { /* fall through */ }
  return { ...BUILTIN_PRESETS.find(p => p.id === "builtin:party")!.config };
}
export function savePartyDisplay(storage: Pick<Storage, "setItem">, config: NpDisplayConfig): void {
  try { storage.setItem(partyDisplayKey, JSON.stringify(normalizeDisplayConfig(config))); } catch { /* storage can be unavailable */ }
}
