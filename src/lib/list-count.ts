import { countLabel } from "./list-filters";

/** The one count wording: "13 tracks", or "200 of 3,357 albums" only when the list is partial. */
export function listCountLabel(shown: number, noun = "track", total?: number): string {
  return total !== undefined && total !== shown ? `${shown.toLocaleString("en-US")} of ${countLabel(total, noun)}` : countLabel(shown, noun);
}
