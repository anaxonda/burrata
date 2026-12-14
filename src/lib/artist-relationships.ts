import { compareTrackText } from "./track-sort";
import type { ArtistCollaboration, ArtistRef, ArtistSourceCoverage } from "./artist-types";

export type RelationshipDirection = "forward" | "backward" | null;

export interface RelationshipSource {
  provider: string;
  url: string;
}

export interface RelationshipEntry {
  name: string;
  artist: ArtistRef | null;
  dates: string | null;
  attributes: string[];
  sources: RelationshipSource[];
}

export interface RelationshipGroup {
  key: string;
  label: string;
  entries: RelationshipEntry[];
}

export interface ProviderStatusChip {
  provider: string;
  ok: boolean;
  label: string;
  url: string | null;
}

interface Mapping { key: string; label: string; attribute?: string }

const GROUP_ORDER = ["member-of", "members", "founded", "founded-by", "real-name", "aka", "labels", "collaborated", "subgroups", "supporting", "tribute", "family", "other"];

const GROUP_LABELS: Record<string, string> = {
  "member-of": "Member of", members: "Members", founded: "Founded", "founded-by": "Founded by",
  "real-name": "Real name / Legal identity", aka: "Also known as", labels: "Signed to / labels", collaborated: "Collaborated with",
  subgroups: "Related groups", supporting: "Supporting musician", tribute: "Tribute", family: "Family and personal",
  other: "Other relationships",
};

const normalizeRole = (role: string) => role.trim().toLowerCase().replace(/[_-]+/g, " ").replace(/\s+/g, " ");

export const humanizeRole = (role: string) => {
  const text = normalizeRole(role);
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : "Related artist";
};

export function parseDirection(description?: string | null): RelationshipDirection {
  const match = /direction:\s*(forward|backward)/i.exec(description ?? "");
  return match ? (match[1].toLowerCase() as "forward" | "backward") : null;
}

/** Map a provider relation type + direction (from the viewed artist's side) to a display group. */
export function mapRelationship(role: string, direction: RelationshipDirection): Mapping {
  const type = normalizeRole(role);
  const forward = direction !== "backward";
  const make = (key: string, attribute?: string): Mapping => ({ key, label: GROUP_LABELS[key], attribute });
  switch (type) {
    case "member": return make("members");
    case "group member of": return make("member-of");
    case "member of band": return make(forward ? "member-of" : "members");
    case "founder": return make(forward ? "founded" : "founded-by");
    case "is person": return make(forward ? "aka" : "real-name");
    case "collaboration": return make("collaborated");
    case "subgroup": return make("subgroups");
    case "supporting musician": case "vocal supporting musician": case "instrumental supporting musician":
      return make("supporting");
    case "name variation": return make("aka", "Name variation");
    case "tribute": return make("tribute");
    case "personal relationship": case "parent": case "sibling": case "married": case "involved with":
      return make("family");
    case "conductor position": case "artistic director":
      return { key: "other", label: GROUP_LABELS.other, attribute: humanizeRole(type) };
    default:
      if (type.startsWith("label ")) {
        const kind = type.slice(6);
        return make("labels", kind === "recording contract" ? undefined : humanizeRole(kind));
      }
      return { key: "other", label: GROUP_LABELS.other, attribute: humanizeRole(role) };
  }
}

export function formatDateRange(value?: string | null): string | null {
  const text = (value ?? "").trim();
  if (!text || /^unknown$/i.test(text)) return null;
  const parts = text.split(/\s*(?:\/|–|—|\bto\b)\s*/).map(part => part.trim());
  if (parts.length === 2) {
    const [start, end] = parts;
    if (start && end) return start === end ? start : `${start}–${end}`;
    if (start) return `since ${start}`;
    if (end) return `until ${end}`;
    return null;
  }
  return text;
}

const nameKey = (name: string) => name.normalize("NFKD").replace(/[̀-ͯ]/g, "").toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();

const providerFromUrl = (url: string) => /musicbrainz\.org/i.test(url) ? "musicbrainz" : /discogs\.com/i.test(url) ? "discogs" : "";

export function groupRelationships(items: ArtistCollaboration[]): RelationshipGroup[] {
  const groups = new Map<string, RelationshipGroup>();
  const index = new Map<string, RelationshipEntry>();
  for (const item of items) {
    const related = item.credits[1];
    if (!related) continue;
    const mapping = mapRelationship(related.role, parseDirection(item.description));
    let group = groups.get(mapping.key);
    if (!group) { group = { key: mapping.key, label: mapping.label, entries: [] }; groups.set(mapping.key, group); }
    const source: RelationshipSource = { provider: related.artist?.provider ?? providerFromUrl(related.sourceUrl || item.sourceUrl), url: related.sourceUrl || item.sourceUrl };
    const attributes = [mapping.attribute, ...(item.attributes ?? []).map(humanizeRole), /former/i.test(item.description ?? "") ? "Former" : null]
      .filter((value): value is string => Boolean(value));
    const dates = formatDateRange(item.date);
    const key = `${mapping.key}\u0000${nameKey(related.name)}`;
    const existing = index.get(key);
    if (existing) {
      if (!existing.sources.some(s => s.provider === source.provider)) existing.sources.push(source);
      for (const attribute of attributes) if (!existing.attributes.includes(attribute)) existing.attributes.push(attribute);
      existing.dates ??= dates;
      existing.artist ??= related.artist ?? null;
    } else {
      const entry: RelationshipEntry = { name: related.name, artist: related.artist ?? null, dates, attributes, sources: [source] };
      index.set(key, entry);
      group.entries.push(entry);
    }
  }
  return [...groups.values()]
    .map(group => ({ ...group, entries: [...group.entries].sort((a, b) => compareTrackText(a.name, b.name)) }))
    .sort((a, b) => GROUP_ORDER.indexOf(a.key) - GROUP_ORDER.indexOf(b.key));
}

const PROVIDER_NAMES: Record<string, string> = { musicbrainz: "MusicBrainz", discogs: "Discogs" };
export const relationshipProviderName = (provider: string) => PROVIDER_NAMES[provider] ?? provider;

/** One chip per provider; failures and "not configured" are warnings, "not linked" is omitted. */
export function providerStatusChips(coverage: ArtistSourceCoverage[]): ProviderStatusChip[] {
  const chips: ProviderStatusChip[] = [];
  for (const entry of coverage) {
    const name = relationshipProviderName(entry.provider);
    const status = entry.status.toLowerCase();
    if (status === "available") chips.push({ provider: entry.provider, ok: true, label: `${name} ✓`, url: entry.sourceUrl ?? null });
    else if (status === "not linked") continue;
    else chips.push({ provider: entry.provider, ok: false, label: `${name}: ${entry.detail || status.replaceAll("_", " ")}`, url: entry.sourceUrl ?? null });
  }
  return chips;
}
