import { searchFoldMatchingText } from "./matching-text";

export interface ArtistResultInput {
  id: string;
  name: string;
  sourceId: string;
}

export interface ArtistResultEntry {
  /** Row ids shown as one card. More than one id means identity evidence links them. */
  ids: string[];
  /** Set when this card belongs to a "Possibly the same artist" group of consecutive cards. */
  possibleGroup: number | null;
  /** True for the first card of a possible group, where the label is rendered. */
  leadsPossibleGroup: boolean;
}

/** Case, accents and a leading "the" are ignored. Never used to merge, only to group. */
export function foldedArtistName(name: string): string {
  const folded = searchFoldMatchingText(name).replace(/[^\p{L}\p{M}\p{N}]+/gu, " ").trim();
  const withoutArticle = folded.replace(/^the /u, "");
  return withoutArticle || folded;
}

/**
 * Merge rows linked by identity evidence into one card, and place unproven same-name cards
 * consecutively. `proof` lists pairs of row ids that evidence proves are the same artist.
 * Names alone never merge. Cards keep their first-appearance position; a possible group sits
 * where its earliest card sat, MusicBrainz first, then in the caller's existing (ranked, source) order.
 */
export function groupArtistResults(
  rows: readonly ArtistResultInput[],
  proof: ReadonlyArray<readonly [string, string]> = [],
): ArtistResultEntry[] {
  const index = new Map(rows.map((row, position) => [row.id, position]));
  const parent = rows.map((_, position) => position);
  const find = (item: number): number => { while (parent[item] !== item) { parent[item] = parent[parent[item]!]!; item = parent[item]!; } return item; };
  for (const [a, b] of proof) {
    const left = index.get(a), right = index.get(b);
    if (left === undefined || right === undefined) continue;
    const [low, high] = [find(left), find(right)].sort((x, y) => x - y);
    parent[high!] = low!;
  }
  const cardMembers = new Map<number, number[]>();
  rows.forEach((_, position) => {
    const key = find(position);
    cardMembers.set(key, [...(cardMembers.get(key) ?? []), position]);
  });
  const cards = [...cardMembers.values()].sort((a, b) => a[0]! - b[0]!);
  const nameOwners = new Map<string, number[]>();
  cards.forEach((members, card) => {
    for (const name of new Set(members.map(member => foldedArtistName(rows[member]!.name)).filter(Boolean))) {
      nameOwners.set(name, [...(nameOwners.get(name) ?? []), card]);
    }
  });
  // Cards sharing any folded name form a possible group (transitively).
  const group = cards.map((_, card) => card);
  const groupRoot = (card: number): number => { while (group[card] !== card) { group[card] = group[group[card]!]!; card = group[card]!; } return card; };
  for (const owners of nameOwners.values()) {
    for (const card of owners.slice(1)) {
      const [low, high] = [groupRoot(owners[0]!), groupRoot(card)].sort((x, y) => x - y);
      group[high!] = low!;
    }
  }
  const byGroup = new Map<number, number[]>();
  cards.forEach((_, card) => byGroup.set(groupRoot(card), [...(byGroup.get(groupRoot(card)) ?? []), card]));
  const rank = (card: number) => {
    const sources = cards[card]!.map(member => rows[member]!.sourceId);
    return { musicBrainz: sources.includes("musicbrainz") ? 0 : 1 };
  };
  const result: ArtistResultEntry[] = [];
  let possibleGroup = 0;
  const emitted = new Set<number>();
  cards.forEach((_, card) => {
    const root = groupRoot(card);
    if (emitted.has(root)) return;
    emitted.add(root);
    const members = byGroup.get(root)!;
    const toEntry = (item: number, grouped: boolean, lead: boolean): ArtistResultEntry => ({
      ids: cards[item]!.map(member => rows[member]!.id),
      possibleGroup: grouped ? possibleGroup : null,
      leadsPossibleGroup: lead,
    });
    if (members.length < 2) { result.push(toEntry(card, false, false)); return; }
    members.sort((a, b) => { const left = rank(a), right = rank(b); return left.musicBrainz - right.musicBrainz || a - b; });
    members.forEach((item, position) => result.push(toEntry(item, true, position === 0)));
    possibleGroup++;
  });
  return result;
}
