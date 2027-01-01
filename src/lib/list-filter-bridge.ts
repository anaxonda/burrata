import { releaseArguments, type ReleaseBounds } from "./release-window";
// Adapters for pages whose sort/filter variables predate the unified panel: they keep their own variables and the panel
// reads and writes them through these two functions (use with `bind:filter={() => fromLegacy(...), next => apply(toLegacy(next))}`).
import { defaultState, downloadAvailabilityOf, hasSavedState, lengthState, lengthValues, loadState, type ListFilterSpec, type ListFilterState, type SortDir } from "./list-filters";

export interface LegacyFilterVars extends ReleaseBounds {
  sort: string; dir: SortDir; availability?: "all" | "downloaded" | "not-downloaded"; minDuration?: string; maxDuration?: string; noted?: boolean;
}

export interface TrackSortChoice { id: string; label: string; disabled?: boolean }
export interface TrackListSpecOptions { id: string; sorts: TrackSortChoice[]; downloads?: boolean; length?: boolean; release?: boolean; notes?: boolean; defaultSort?: string }

/** Spec for a track list sorted by the page's own sort fields (unavailable fields stay listed but disabled). */
export function trackListSpec(options: TrackListSpecOptions): ListFilterSpec {
  return {
    id: options.id, sorts: options.sorts.map(({ id, label, disabled }) => ({ id, label, disabled })), defaultSort: options.defaultSort ?? options.sorts[0]?.id, defaultDir: "asc",
    show: [...(options.downloads ? ["downloaded" as const, "not-downloaded" as const] : []), ...(options.notes ? ["notes" as const] : [])], length: options.length, release: options.release,
  };
}

export function fromLegacy(spec: ListFilterSpec, vars: LegacyFilterVars): ListFilterState {
  const show: ListFilterState["show"] = [];
  if (vars.availability === "downloaded" || vars.availability === "not-downloaded") show.push(vars.availability);
  if (vars.noted) show.push("notes");
  return { ...defaultState(spec), sort: vars.sort, dir: vars.dir, show, ...lengthState(vars.minDuration ?? "", vars.maxDuration ?? ""), ...(spec.release ? releaseArguments(vars) : {}) };
}

export function toLegacy(state: ListFilterState): Required<LegacyFilterVars> {
  const bounds = lengthValues(state);
  return { sort: state.sort, dir: state.dir, availability: downloadAvailabilityOf(state), minDuration: bounds.min, maxDuration: bounds.max, releaseFrom: state.releaseFrom ?? "", releaseTo: state.releaseTo ?? "", noted: state.show.includes("notes") };
}

export const TRACK_SORT_FIELDS: [string, string][] = [["title", "Title"], ["artist", "Artist"], ["album", "Album"], ["duration", "Duration"], ["releaseDate", "Release date"], ["dateAdded", "Date added"], ["bpm", "BPM"], ["key", "Key"], ["plays", "Plays on service"], ["views", "Views"]];
/** The page's first (natural-order) sort followed by the standard track fields; fields the loaded tracks lack are disabled. */
export function trackSortChoices(first: { id: string; label: string }, availability: Record<string, boolean | undefined>, labelFor: (field: string, label: string) => string): TrackSortChoice[] {
  return [first, ...TRACK_SORT_FIELDS.map(([id, label]) => ({ id, label: labelFor(id, label), disabled: !availability[id] }))];
}

const restored = new Set<string>();
/**
 * Pages that keep their own sort/filter variables never call loadState, so a saved panel state was never applied after
 * a restart. Call this when the page (or its spec) appears: once per list and session it applies the saved state through
 * `apply`, which writes the page's own variables. Lists with no saved state are left alone.
 */
export function restoreSavedOnce(spec: ListFilterSpec, apply: (state: ListFilterState) => void): boolean {
  if (restored.has(spec.id)) return false;
  restored.add(spec.id);
  if (!hasSavedState(spec)) return false;
  apply(loadState(spec));
  return true;
}
/** Test hook: forget which lists were restored. */
export function resetRestoredForTests() { restored.clear(); }
