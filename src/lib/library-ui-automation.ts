import type { ClassicalLibraryIndex, LibraryComposer, LibraryWork } from "./classical-library";
import type { LibraryBrowserState } from "./library";

/** An automation request for a Library → Composers page. */
export type ClassicalNavigationTarget = { composerKey?: string; composerName?: string; workKey?: string };

export type ResolvedClassicalTarget = { composer: LibraryComposer; work: LibraryWork | null };

export const AUTOMATION_LIBRARY_TABS = ["tracks", "artists", "albums", "works", "bookmarks"] as const satisfies readonly LibraryBrowserState["tab"][];

const fold = (value: string) => value.normalize("NFKD").replace(/\p{M}/gu, "").toLowerCase().replace(/\s+/g, " ").trim();

/**
 * The composer (and work) a request names, as the Composers tab would show
 * them. A composer name must name exactly one composer (by its name or a
 * credited spelling); an unknown or ambiguous target resolves to null.
 */
export function resolveClassicalTarget(index: ClassicalLibraryIndex, target: ClassicalNavigationTarget): ResolvedClassicalTarget | null {
  const named = (composer: LibraryComposer | undefined) => composer && composer.key ? composer : null;
  if (target.workKey !== undefined) {
    const work = index.works.get(target.workKey);
    const composer = work ? named(index.composers.find(entry => entry.key === work.composerKey)) : null;
    return work && composer ? { composer, work } : null;
  }
  if (target.composerKey !== undefined) {
    const composer = named(index.composers.find(entry => entry.key === target.composerKey));
    return composer ? { composer, work: null } : null;
  }
  if (target.composerName !== undefined) {
    const name = fold(target.composerName);
    if (!name) return null;
    const matches = index.composers.filter(entry => entry.key && [entry.name, ...entry.aliases].some(spelling => fold(spelling) === name));
    return matches.length === 1 ? { composer: matches[0]!, work: null } : null;
  }
  return null;
}

/** The Library state the Composers tab navigates to for a composer or work page. */
export function classicalLibraryState(base: LibraryBrowserState, resolved: ResolvedClassicalTarget): LibraryBrowserState {
  return {
    ...base, tab: "works", entity: null, composerKey: resolved.composer.key, workKey: resolved.work?.key ?? null,
    query: "", classicalSort: "catalogue", classicalForm: "", entityDescending: false, scroll: 0,
  };
}

/** Identities and titles of the opened page, for follow-up composerKey/workKey targets. */
export function classicalPageReceipt(resolved: ResolvedClassicalTarget) {
  return {
    composer: { key: resolved.composer.key, name: resolved.composer.name },
    works: resolved.composer.works.slice(0, 200).map(work => ({ key: work.key, title: work.title, ...(work.catalogue ? { catalogue: work.catalogue } : {}) })),
    work: resolved.work ? { key: resolved.work.key, title: resolved.work.title } : null,
  };
}
