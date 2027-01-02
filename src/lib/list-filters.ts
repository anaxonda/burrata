import { parseDurationBound } from "./track-sort";
import { parseReleaseWindow, releaseArguments, releaseMatches, type ReleaseBounds } from "./release-window";

// One filter/sort model for every list. Pages declare a ListFilterSpec (which sections and options they support) and
// hold a ListFilterState; src/FilterPanel.svelte draws it and ListHeader hosts it. Pure helpers here apply and describe.

export type SortId = "recent" | "title" | "artist" | "album" | "duration" | "plays" | "release" | string;
export type SortDir = "asc" | "desc";
export type ShowFlag = "liked" | "downloaded" | "not-downloaded" | "offline" | "notes" | "bookmarks";
export type TypeId = "tracks" | "albums" | "sets" | "live" | "remixes";
export type LengthPreset = "" | "short" | "medium" | "long" | "set";

export const SORT_LABELS: Record<string, string> = { recent: "Recently added", title: "Title", artist: "Artist", album: "Album", duration: "Duration", plays: "Plays on service", release: "Release date", lastPlayed: "Last played", myPlays: "My plays", dateAdded: "Date added" };
export const SHOW_LABELS: Record<ShowFlag, string> = { liked: "Liked", downloaded: "Downloaded", "not-downloaded": "Not downloaded", offline: "Available offline", notes: "With notes", bookmarks: "With bookmarks" };
export const TYPE_LABELS: Record<TypeId, string> = { tracks: "Tracks", albums: "Albums", sets: "Sets/mixes", live: "Live", remixes: "Remixes" };
export const LENGTH_PRESETS: { id: Exclude<LengthPreset, "">; label: string; min: number; max: number }[] = [
  { id: "short", label: "Under 3 min", min: 0, max: 180 },
  { id: "medium", label: "3–10 min", min: 180, max: 600 },
  { id: "long", label: "10–20 min", min: 600, max: 1200 },
  { id: "set", label: "Over 20 min", min: 1200, max: Infinity },
];
export const VIEW_LABELS: Record<string, string> = { list: "List", grid: "Grid", compact: "Compact" };
export const GROUP_LABELS: Record<string, string> = { none: "None", track: "Track", album: "Album", artist: "Artist", source: "Source" };

export interface SortOption { id: SortId; label?: string; /** Shown but not selectable (the field is absent from the loaded list). */ disabled?: boolean; /** One order only: the sort menu offers no direction. */ fixed?: boolean }
export interface Choice { id: string; label: string }
/** A page-specific option that has no home in the fixed sections; drawn inside `section` as single-choice chips (or a select when long). */
export interface ExtraFilter { id: string; label: string; section: "show" | "source" | "type" | "length"; choices: Choice[]; /** value meaning "no filter" */ none?: string; /** A typed value instead of choices (pass `choices: []`). */ input?: "number" | "text"; placeholder?: string; maxLength?: number; /** Accessible name when the visible label is too short. */ ariaLabel?: string; /** Always chips, however many choices. */ chips?: boolean; /** Several choices at once, kept as one comma separated value (ids hold no commas). `custom` also takes a typed value. */ multi?: { custom?: boolean; /** A long list is found by typing; the first choices are offered as chips. */ search?: boolean; /** Always a drop-down, never chips to pick from; a long list gets a field that narrows it. */ dropdown?: boolean }; /** Label and choices on one row. */ inline?: boolean; /** Two neighbouring fields with this share one row (From and to). */ half?: boolean; /** The row above already names it: the label is for screen readers only. */ unlabelled?: boolean; /** Always a drop-down, however few choices. */ select?: boolean; /** The page keeps this value (navigation state); it is never saved with the panel. */ transient?: boolean; }

export interface ListFilterSpec {
  /** Persistence key: one per list. */
  id: string;
  /** This list's choices last only while it is open: nothing is saved. */
  unsaved?: boolean;
  sorts?: SortOption[];
  defaultSort?: SortId;
  defaultDir?: SortDir;
  show?: ShowFlag[];
  /** Sources present for this list; the panel hides the section when fewer than 1. */
  sources?: Choice[];
  types?: TypeId[];
  length?: boolean;
  release?: boolean;
  views?: string[];
  defaultView?: string;
  /** The list can draw cards: the View section also offers card size and "Detailed cards" (lib/grid-card-prefs). */
  gridCards?: boolean;
  groups?: string[];
  defaultGroup?: string;
  extras?: ExtraFilter[];
  /** For lists where every change costs a request: the panel edits a copy until this button is pressed. `problem` says why it cannot be. */
  apply?: { label: string; problem?: (state: ListFilterState) => string };
}

/** The values of a `multi` extra filter. */
export function chosenValues(state: ListFilterState, id: string): string[] {
  return (state.extras[id] ?? "").split(",").map(value => value.trim()).filter(Boolean);
}

export interface ListFilterState extends ReleaseBounds {
  sort: SortId;
  dir: SortDir;
  show: ShowFlag[];
  sources: string[];
  types: TypeId[];
  length: LengthPreset;
  /** Typed length bounds (seconds or mm:ss) that no preset stands for; absent in states saved before they existed. */
  bounds?: { min: string; max: string };
  view: string;
  group: string;
  extras: Record<string, string>;
}

export function sortLabel(spec: ListFilterSpec, id: SortId): string {
  return spec.sorts?.find(sort => sort.id === id)?.label ?? SORT_LABELS[id] ?? id;
}

export function defaultState(spec: ListFilterSpec): ListFilterState {
  return {
    sort: spec.defaultSort ?? spec.sorts?.[0]?.id ?? "", dir: spec.defaultDir ?? "asc", show: [], sources: [], types: [], length: "",
    view: spec.defaultView ?? spec.views?.[0] ?? "", group: spec.defaultGroup ?? (spec.groups ? "none" : ""),
    extras: Object.fromEntries((spec.extras ?? []).map(extra => [extra.id, extra.none ?? ""])),
  };
}

const sameSet = (a: string[], b: string[]) => a.length === b.length && a.every(value => b.includes(value));

/** True when `state` equals the spec's defaults. */
export function isDefault(spec: ListFilterSpec, state: ListFilterState): boolean {
  return activeCount(spec, state) === 0 && state.view === defaultState(spec).view;
}

export interface ActiveChip { id: string; label: string; clear: (state: ListFilterState) => ListFilterState }

/** Non-default settings as removable chips ("Downloaded", "Spotify", "Sorted: Plays ↓"). Sort and view are included. */
export function describe(spec: ListFilterSpec, state: ListFilterState): ActiveChip[] {
  const base = defaultState(spec);
  const chips: ActiveChip[] = [];
  if (spec.sorts && (state.sort !== base.sort || state.dir !== base.dir)) {
    chips.push({ id: "sort", label: `Sorted: ${sortLabel(spec, state.sort)} ${state.dir === "desc" ? "↓" : "↑"}`, clear: s => ({ ...s, sort: base.sort, dir: base.dir }) });
  }
  for (const flag of state.show) chips.push({ id: `show:${flag}`, label: SHOW_LABELS[flag], clear: s => ({ ...s, show: s.show.filter(value => value !== flag) }) });
  for (const source of state.sources) chips.push({ id: `source:${source}`, label: spec.sources?.find(choice => choice.id === source)?.label ?? source, clear: s => ({ ...s, sources: s.sources.filter(value => value !== source) }) });
  for (const type of state.types) chips.push({ id: `type:${type}`, label: TYPE_LABELS[type], clear: s => ({ ...s, types: s.types.filter(value => value !== type) }) });
  const length = lengthChipLabel(state);
  if (length) chips.push({ id: "length", label: length, clear: s => ({ ...s, length: "", bounds: undefined }) });
  const { releaseFrom, releaseTo } = spec.release ? releaseArguments(state) : {};
  if (releaseFrom || releaseTo) {
    const span = releaseFrom && releaseTo ? `${releaseFrom} through ${releaseTo}` : releaseFrom ? `from ${releaseFrom}` : `through ${releaseTo}`;
    chips.push({ id: "released", label: `Released ${span}`, clear: s => ({ ...s, releaseFrom: undefined, releaseTo: undefined }) });
  }
  if (spec.groups && state.group !== base.group) chips.push({ id: "group", label: `Group: ${GROUP_LABELS[state.group] ?? state.group}`, clear: s => ({ ...s, group: base.group }) });
  for (const extra of spec.extras ?? []) {
    const value = state.extras[extra.id] ?? extra.none ?? "";
    const named = (id: string) => extra.choices.find(choice => choice.id === id)?.label ?? id;
    if (value !== (extra.none ?? "")) chips.push({ id: `extra:${extra.id}`, label: `${extra.label}: ${extra.multi ? chosenValues(state, extra.id).map(named).join(", ") : named(value)}`, clear: s => ({ ...s, extras: { ...s.extras, [extra.id]: extra.none ?? "" } }) });
  }
  return chips;
}

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;

/** What typed bounds actually filter by: invalid text is ignored, and so is a From that is greater than To. */
export function durationRange(min: string | number | null | undefined, max: string | number | null | undefined): { minDurationSeconds?: number; maxDurationSeconds?: number } {
  const lower = parseDurationBound(min), upper = parseDurationBound(max);
  if (lower !== null && upper !== null && lower > upper) return {};
  return { ...(lower === null ? {} : { minDurationSeconds: lower }), ...(upper === null ? {} : { maxDurationSeconds: upper }) };
}

/** Which of the two typed fields to mark, and why. */
export function lengthProblems(min: string, max: string): { min: boolean; max: boolean; message: string } {
  const lower = parseDurationBound(min), upper = parseDurationBound(max);
  const badMin = Boolean(min.trim()) && lower === null, badMax = Boolean(max.trim()) && upper === null;
  if (badMin || badMax) return { min: badMin, max: badMax, message: "Use seconds or mm:ss" };
  const reversed = lower !== null && upper !== null && lower > upper;
  return { min: reversed, max: reversed, message: reversed ? "From is longer than To" : "" };
}

/** The From and To texts a state stands for: typed bounds, else the preset's. */
export function lengthValues(state: { length: LengthPreset; bounds?: { min: string; max: string } }): { min: string; max: string } {
  return state.bounds ?? lengthBounds(state.length);
}

/** The length part of a state for these texts: a preset's exact bounds select it, both empty mean any length. */
export function lengthState(min: string, max: string): { length: LengthPreset; bounds: { min: string; max: string } | undefined } {
  const length = presetFor(min, max);
  return { length, bounds: length || (!min.trim() && !max.trim()) ? undefined : { min, max } };
}

function lengthChipLabel(state: ListFilterState): string {
  if (state.length) return LENGTH_PRESETS.find(preset => preset.id === state.length)?.label ?? state.length;
  if (!state.bounds) return "";
  const { minDurationSeconds: min, maxDurationSeconds: max } = durationRange(state.bounds.min, state.bounds.max);
  if (min !== undefined && max !== undefined) return `${clock(min)}–${clock(max)}`;
  return min !== undefined ? `From ${clock(min)}` : max !== undefined ? `Up to ${clock(max)}` : "";
}

/** Count for the filter button badge: every non-default setting except the view layout. */
export function activeCount(spec: ListFilterSpec, state: ListFilterState): number {
  return describe(spec, state).length;
}

export function toggleIn<T>(list: T[], value: T): T[] {
  return list.includes(value) ? list.filter(item => item !== value) : [...list, value];
}

// "Downloaded" and "Not downloaded" contradict each other: turning one on turns the other off.
export function toggleShow(state: ListFilterState, flag: ShowFlag): ListFilterState {
  let show = toggleIn(state.show, flag);
  if (show.includes(flag)) {
    if (flag === "downloaded") show = show.filter(value => value !== "not-downloaded");
    if (flag === "not-downloaded") show = show.filter(value => value !== "downloaded");
  }
  return { ...state, show };
}

/** Choosing the active sort flips direction; choosing another sort starts it ascending (text) or descending (recent, plays, release, duration). */
export function chooseSort(state: ListFilterState, id: SortId): ListFilterState {
  if (state.sort === id) return state;
  return { ...state, sort: id, dir: ["recent", "plays", "release", "lastPlayed", "myPlays"].includes(id) ? "desc" : "asc" };
}

export function inLength(seconds: number | null | undefined, preset: LengthPreset): boolean {
  if (!preset) return true;
  const range = LENGTH_PRESETS.find(entry => entry.id === preset);
  if (!range || seconds == null || !Number.isFinite(seconds)) return false;
  return seconds >= range.min && seconds < range.max;
}

/** What apply() needs to know about a row; pages map their own rows with one small adapter. */
export interface FilterAdapter<T> {
  liked?: (row: T) => boolean;
  downloaded?: (row: T) => boolean;
  offline?: (row: T) => boolean;
  notes?: (row: T) => boolean;
  bookmarks?: (row: T) => boolean;
  source?: (row: T) => string | undefined;
  type?: (row: T) => TypeId | undefined;
  seconds?: (row: T) => number | null | undefined;
  releaseDate?: (row: T) => string | null | undefined;
  /** Sort keys the page can compare; a missing key leaves the order unchanged. */
  compare?: Partial<Record<string, (a: T, b: T) => number>>;
  /** Evaluated for each ExtraFilter value that is not "none". */
  extra?: Record<string, (row: T, value: string) => boolean>;
}

export function applyFilters<T>(rows: readonly T[], spec: ListFilterSpec, state: ListFilterState, adapter: FilterAdapter<T>): T[] {
  const showTests: Record<ShowFlag, ((row: T) => boolean) | undefined> = {
    liked: adapter.liked, downloaded: adapter.downloaded, "not-downloaded": adapter.downloaded && (row => !adapter.downloaded!(row)),
    offline: adapter.offline, notes: adapter.notes, bookmarks: adapter.bookmarks,
  };
  const release = spec.release && adapter.releaseDate ? parseReleaseWindow(state) : undefined;
  let out = rows.filter(row => {
    if (spec.release && adapter.releaseDate && !releaseMatches(adapter.releaseDate(row), release ?? null)) return false;
    for (const flag of state.show) { const test = showTests[flag]; if (test && !test(row)) return false; }
    if (state.sources.length && adapter.source && !state.sources.includes(adapter.source(row) ?? "")) return false;
    if (state.types.length && adapter.type) { const type = adapter.type(row); if (!type || !state.types.includes(type)) return false; }
    if (state.length && adapter.seconds && !inLength(adapter.seconds(row), state.length)) return false;
    if (!state.length && state.bounds && adapter.seconds) {
      const { minDurationSeconds: min, maxDurationSeconds: max } = durationRange(state.bounds.min, state.bounds.max);
      if (min !== undefined || max !== undefined) {
        const seconds = adapter.seconds(row);
        if (seconds == null || !Number.isFinite(seconds) || (min !== undefined && seconds < min) || (max !== undefined && seconds > max)) return false;
      }
    }
    for (const extra of spec.extras ?? []) {
      const value = state.extras[extra.id] ?? extra.none ?? "";
      const test = adapter.extra?.[extra.id];
      if (test && value !== (extra.none ?? "") && !test(row, value)) return false;
    }
    return true;
  });
  const compare = adapter.compare?.[state.sort];
  if (compare) out = [...out].sort((a, b) => (state.dir === "desc" ? -1 : 1) * compare(a, b));
  return out;
}

/** "312 tracks" / "1 track". */
export function countLabel(count: number, noun = "track"): string {
  return `${count.toLocaleString("en-US")} ${noun}${count === 1 ? "" : "s"}`;
}

// ---- Persistence: per list, with an optional default for all lists (sort, direction, view, group only).
const KEY = (id: string) => `burrata.list-filter.${id}`;
const DEFAULT_KEY = "burrata.list-filter.default";
function storage(): Storage | undefined { try { return globalThis.localStorage; } catch { return undefined; } }
function read(key: string): Partial<ListFilterState> | null {
  try { const raw = storage()?.getItem(key); return raw ? (JSON.parse(raw) as Partial<ListFilterState>) : null; } catch { return null; }
}

/** Clamp a stored value to what the spec supports, so an old or foreign entry cannot select a missing option. */
export function sanitize(spec: ListFilterSpec, saved: Partial<ListFilterState> | null | undefined): ListFilterState {
  const base = defaultState(spec);
  if (!saved || typeof saved !== "object") return base;
  const ids = new Set((spec.sorts ?? []).map(sort => sort.id));
  const arr = <T extends string>(value: unknown, allowed: readonly T[] | undefined): T[] => Array.isArray(value) && allowed ? value.filter((item): item is T => allowed.includes(item as T)) : [];
  const extras = { ...base.extras };
  for (const extra of spec.extras ?? []) { if (extra.transient) { delete extras[extra.id]; continue; } const value = saved.extras?.[extra.id]; if (typeof value === "string" && (extra.input || extra.multi?.custom || (extra.multi ? value.split(",") : [value]).every(part => extra.choices.some(choice => choice.id === part)))) extras[extra.id] = value; }
  const typed = spec.length && typeof saved.bounds?.min === "string" && typeof saved.bounds?.max === "string" ? { min: saved.bounds.min, max: saved.bounds.max } : undefined;
  return {
    sort: typeof saved.sort === "string" && ids.has(saved.sort) ? saved.sort : base.sort,
    dir: saved.dir === "asc" || saved.dir === "desc" ? saved.dir : base.dir,
    show: arr(saved.show, spec.show), sources: Array.isArray(saved.sources) ? saved.sources.filter(value => typeof value === "string") : [],
    types: arr(saved.types, spec.types), length: spec.length && LENGTH_PRESETS.some(preset => preset.id === saved.length) ? saved.length! : "",
    view: typeof saved.view === "string" && spec.views?.includes(saved.view) ? saved.view : base.view,
    group: typeof saved.group === "string" && spec.groups?.includes(saved.group) ? saved.group : base.group,
    extras,
    ...(typed ? { bounds: typed } : {}),
    ...(spec.release ? releaseArguments({
      releaseFrom: typeof saved.releaseFrom === "string" ? saved.releaseFrom : undefined,
      releaseTo: typeof saved.releaseTo === "string" ? saved.releaseTo : undefined,
    }) : {}),
  };
}

/** True when this list has a saved panel state of its own. */
export function hasSavedState(spec: ListFilterSpec): boolean { return read(KEY(spec.id)) !== null; }

export function loadState(spec: ListFilterSpec): ListFilterState {
  const own = read(KEY(spec.id));
  if (own) return sanitize(spec, own);
  const shared = read(DEFAULT_KEY);
  if (!shared) return defaultState(spec);
  // Only the presentation settings are shared; filters never leak between lists.
  return sanitize(spec, { sort: shared.sort, dir: shared.dir, view: shared.view, group: shared.group });
}

export function saveState(spec: ListFilterSpec, state: ListFilterState) {
  if (spec.unsaved) return;
  const transient = new Set((spec.extras ?? []).filter(extra => extra.transient).map(extra => extra.id));
  const stored = transient.size ? { ...state, extras: Object.fromEntries(Object.entries(state.extras).filter(([id]) => !transient.has(id))) } : state;
  try { storage()?.setItem(KEY(spec.id), JSON.stringify(stored)); } catch { /* Session only. */ }
}

export function saveAsDefaultForAll(state: ListFilterState) {
  try { storage()?.setItem(DEFAULT_KEY, JSON.stringify({ sort: state.sort, dir: state.dir, view: state.view, group: state.group })); } catch { /* Session only. */ }
}

/** Active filters only (sort and group are presentation, not filters): drives the quiet status line in the list. */
export function filterCount(spec: ListFilterSpec, state: ListFilterState): number {
  return describe(spec, state).filter(chip => chip.id !== "sort" && chip.id !== "group").length;
}

// ---- Bridges for pages that still filter with the older variables (host args, mm:ss strings, "all|downloaded|not-downloaded").
/** The min/max duration strings (mm:ss, "" for open) that a length preset stands for. */
export function lengthBounds(preset: LengthPreset): { min: string; max: string } {
  const range = LENGTH_PRESETS.find(entry => entry.id === preset);
  if (!range) return { min: "", max: "" };
  return { min: range.min > 0 ? clock(range.min) : "", max: Number.isFinite(range.max) ? clock(range.max) : "" };
}
export function downloadAvailabilityOf(state: ListFilterState): "all" | "downloaded" | "not-downloaded" {
  return state.show.includes("downloaded") ? "downloaded" : state.show.includes("not-downloaded") ? "not-downloaded" : "all";
}
/** The preset whose bounds equal these mm:ss strings, or "" (custom or open). */
export function presetFor(min: string, max: string): LengthPreset {
  return LENGTH_PRESETS.find(preset => { const bounds = lengthBounds(preset.id); return bounds.min === min.trim() && bounds.max === max.trim(); })?.id ?? "";
}
