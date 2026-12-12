/**
 * Which edition-discovery control a MusicBrainz release group shows.
 * The edition count is unknown until editions load (the release-group listing carries none),
 * so offer a lookup without promising a choice; after loading, nothing is shown when the group
 * dedupes to a single playable edition, and "More editions" stays while more pages exist.
 */
export type EditionDiscoveryControl = "check" | "more" | "done" | "none";

export function editionDiscoveryControl(loaded: boolean, hasNextPage: boolean, distinctEditions: number): EditionDiscoveryControl {
  if (!loaded) return "check";
  if (hasNextPage) return "more";
  return distinctEditions > 1 ? "done" : "none";
}
