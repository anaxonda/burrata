import type { Candidate } from "../lib/types";

export type CandidateSort = "match" | "quality" | "size" | "availability" | "duration";
export type CandidateGroup = { provider: string; candidates: Candidate[] };

const providerName = (candidate: Candidate) => candidate.provider.trim() || "Other source";
const formats = (candidate: Candidate) => candidate.formats ?? [];
const advertisedLossless = (candidate: Candidate) => formats(candidate).some((format) => format.lossless);
const bitrate = (candidate: Candidate) => {
  const values = formats(candidate).map((format) => format.bitrate).filter((value): value is number => typeof value === "number" && value > 0);
  return values.length ? Math.max(...values) : candidate.source?.bitrate_kbps ?? null;
};
const availability = (candidate: Candidate) => candidate.permission === "restricted" ? 0 : candidate.source?.username?.trim() ? 1 : candidate.url ? 2 : 0;

function sourceSizes(candidate: Candidate, formatId?: string) {
  const peerSize = candidate.source?.size_bytes;
  const reported = typeof peerSize === "number" && Number.isFinite(peerSize) && peerSize > 0
    ? [peerSize]
    : formats(candidate).filter(format => !formatId || format.id === formatId).map(format => format.sizeBytes);
  return reported.filter((size): size is number => typeof size === "number" && Number.isFinite(size) && size > 0);
}

const size = (candidate: Candidate) => Math.max(0, ...sourceSizes(candidate));

export function candidateSizeLabel(candidate: Candidate, formatId?: string) {
  const sizes = sourceSizes(candidate, formatId);
  if (!sizes.length) return "Size unknown";
  const smallest = formatSourceSize(Math.min(...sizes)), largest = formatSourceSize(Math.max(...sizes));
  return smallest === largest ? smallest : `${smallest}–${largest}`;
}

function compareMatch(a: Candidate, b: Candidate) {
  const confidence = (value: string) => ({ high: 3, medium: 2, low: 1 }[value.toLowerCase()] ?? 0);
  return confidence(b.confidence) - confidence(a.confidence) || b.score - a.score;
}

function compareQuality(a: Candidate, b: Candidate) {
  // Lossless is a declared source property, not proof that a peer file is authentic.
  // Bitrate only ranks candidates when they report the same codec.
  const losslessDifference = Number(advertisedLossless(b)) - Number(advertisedLossless(a));
  if (losslessDifference) return losslessDifference;
  const codecOf = (candidate: Candidate) => formats(candidate)[0]?.codec?.toLowerCase() || "";
  if (codecOf(a) === codecOf(b) && bitrate(a) != null && bitrate(b) != null) return bitrate(b)! - bitrate(a)!;
  return 0;
}

export function groupDownloadCandidates(
  candidates: Candidate[],
  options: { preferredProvider?: string; providerOrder?: string[]; sort?: CandidateSort; direction?: "asc" | "desc" } = {},
): CandidateGroup[] {
  const { preferredProvider = "", providerOrder = [], sort = "quality", direction = "asc" } = options;
  const buckets = new Map<string, Candidate[]>();
  for (const candidate of candidates) {
    const name = providerName(candidate);
    const bucket = buckets.get(name) ?? [];
    bucket.push(candidate);
    buckets.set(name, bucket);
  }
  const configured = [preferredProvider, ...providerOrder].filter(Boolean);
  const names = [...buckets.keys()].sort((a, b) => {
    const preferred = Number(b === preferredProvider) - Number(a === preferredProvider);
    if (preferred) return preferred;
    // A public Bandcamp MP3 is the last quality option unless explicitly pinned.
    if (sort === "quality" && (a === "bandcamp" || b === "bandcamp")) return Number(a === "bandcamp") - Number(b === "bandcamp");
    const ai = configured.indexOf(a), bi = configured.indexOf(b);
    if (ai >= 0 || bi >= 0) return (ai < 0 ? Infinity : ai) - (bi < 0 ? Infinity : bi) || a.localeCompare(b);
    return a.localeCompare(b);
  });
  return names.map((provider) => {
    const source = buckets.get(provider)!;
    const ordered = source.map((candidate, index) => ({ candidate, index }));
    ordered.sort((a, b) => {
      let result = 0;
      if (sort === "match") result = compareMatch(a.candidate, b.candidate);
      if (sort === "quality") result = compareQuality(a.candidate, b.candidate) || compareMatch(a.candidate, b.candidate);
      if (sort === "size") result = size(b.candidate) - size(a.candidate) || compareMatch(a.candidate, b.candidate);
      if (sort === "availability") result = availability(b.candidate) - availability(a.candidate) || compareMatch(a.candidate, b.candidate);
      if (sort === "duration") {
        const left = a.candidate.durationSeconds, right = b.candidate.durationSeconds;
        if (typeof left !== "number" || !Number.isFinite(left) || left < 0) result = typeof right !== "number" || !Number.isFinite(right) || right < 0 ? 0 : 1;
        else if (typeof right !== "number" || !Number.isFinite(right) || right < 0) result = -1;
        else result = (left - right) * (direction === "desc" ? -1 : 1);
      }
      return result || a.index - b.index;
    });
    return { provider, candidates: ordered.map(({ candidate }) => candidate) };
  });
}

export function candidateFormatsLabel(candidate: Candidate) {
  return formats(candidate).map((format) => format.codec || format.extension).filter(Boolean).map((value) => value.toUpperCase()).filter((value, index, all) => all.indexOf(value) === index).join(" · ");
}

export function formatSourceSize(bytes?: number | null) {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "Size unknown";
  if (bytes >= 1_073_741_824) return `${(bytes / 1_073_741_824).toFixed(1)} GB`;
  if (bytes >= 1_048_576) return `${(bytes / 1_048_576).toFixed(1)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

export type CandidateFilters = { losslessOnly?: boolean; minBitrate?: string; maxSizeMb?: string; user?: string; freeSlotOnly?: boolean; maxQueue?: string };

const toNumber = (value?: string) => {
  const parsed = Number(String(value ?? "").trim());
  return value && String(value).trim() !== "" && Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
};

/** Soulseek availability facts the server reports as reason codes. */
export function peerAvailability(candidate: Candidate): { freeSlot: boolean | null; queue: number | null } {
  const reasons = candidate.reasons ?? [];
  const freeSlot = reasons.includes("availability:free-upload-slot") ? true : reasons.includes("availability:queued-remotely") ? false : null;
  const queue = reasons.map(reason => /^availability:queue-length:(\d+)$/.exec(reason)?.[1]).find(Boolean);
  return { freeSlot, queue: queue === undefined ? null : Number(queue) };
}

/** Narrow a candidate list by format, bitrate, size, uploader, free slot and queue length. */
export function filterCandidates(candidates: Candidate[], filters: CandidateFilters): Candidate[] {
  const minBitrate = toNumber(filters.minBitrate), maxSize = toNumber(filters.maxSizeMb), maxQueue = toNumber(filters.maxQueue);
  const user = (filters.user ?? "").trim().toLowerCase();
  return candidates.filter(candidate => {
    if (filters.losslessOnly && !advertisedLossless(candidate)) return false;
    if (minBitrate !== null && !advertisedLossless(candidate) && !((bitrate(candidate) ?? 0) >= minBitrate)) return false;
    if (maxSize !== null) {
      const bytes = size(candidate);
      if (bytes > 0 && bytes > maxSize * 1_048_576) return false;
    }
    if (user && !`${candidate.uploader ?? ""} ${candidate.source?.username ?? ""}`.toLowerCase().includes(user)) return false;
    const peer = peerAvailability(candidate);
    if (filters.freeSlotOnly && peer.freeSlot === false) return false;
    if (maxQueue !== null && peer.queue !== null && peer.queue > maxQueue) return false;
    return true;
  });
}

const PROVIDER_LABELS: Record<string, string> = { slskd: "Soulseek", youtube: "YouTube", soundcloud: "SoundCloud", bandcamp: "Bandcamp", monochrome: "Monochrome" };
/** Display name of a download source provider. */
export function providerLabel(provider: string) {
  return PROVIDER_LABELS[provider] ?? (provider ? provider.charAt(0).toUpperCase() + provider.slice(1) : "Other source");
}

export type SourceChip = { provider: string; label: string; count: number };
/** One chip per provider with its candidate count, in the order given by `order` (then alphabetical). */
export function sourceChips(candidates: Candidate[], order: string[] = []): SourceChip[] {
  const counts = new Map<string, number>();
  for (const candidate of candidates) counts.set(providerName(candidate), (counts.get(providerName(candidate)) ?? 0) + 1);
  const rank = (provider: string) => { const index = order.indexOf(provider); return index < 0 ? Infinity : index; };
  return [...counts.entries()]
    .sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b))
    .map(([provider, count]) => ({ provider, label: providerLabel(provider), count }));
}

/** Keep candidates from the chosen providers; an empty choice means every source. */
export function filterBySources(candidates: Candidate[], providers: readonly string[]): Candidate[] {
  return providers.length ? candidates.filter(candidate => providers.includes(providerName(candidate))) : candidates;
}

/** The best usable candidate: strongest match, then quality; restricted sources never win. */
export function bestCandidate(candidates: Candidate[]): Candidate | null {
  const usable = candidates.filter(candidate => candidate.permission !== "restricted");
  if (!usable.length) return null;
  return [...usable].sort((a, b) => compareMatch(a, b) || compareQuality(a, b))[0]!;
}

/** One short line saying why a candidate is recommended. */
export function whyBest(candidate: Candidate): string {
  const parts: string[] = [`${candidate.confidence ? candidate.confidence.charAt(0).toUpperCase() + candidate.confidence.slice(1) : "Best"} match`];
  const rate = bitrate(candidate);
  if (advertisedLossless(candidate)) parts.push("lossless listed");
  else if (rate) parts.push(`${Math.round(rate)} kbps`);
  const peer = peerAvailability(candidate);
  if (peer.freeSlot === true) parts.push("free upload slot");
  else if (peer.queue !== null) parts.push(`queue ${peer.queue}`);
  const reason = candidate.reasons?.find(item => !item.startsWith("availability:"));
  if (reason) parts.push(reason);
  return parts.join(" · ");
}

export type CandidateBadge = { label: string; tone: "good" | "warn" | "muted" };
/** Small status badges for a row: match strength, restricted, unknown size, peer queue. */
export function candidateBadges(candidate: Candidate): CandidateBadge[] {
  const badges: CandidateBadge[] = [];
  const confidence = (candidate.confidence || "").toLowerCase();
  badges.push({ label: confidence ? `${confidence.charAt(0).toUpperCase()}${confidence.slice(1)} match` : "Match ?", tone: confidence === "high" ? "good" : confidence === "low" || !confidence ? "warn" : "muted" });
  if (candidate.permission === "restricted") badges.push({ label: "Restricted", tone: "warn" });
  else if (candidate.source?.username) badges.push({ label: "Peer source · unverified", tone: "muted" });
  const peer = peerAvailability(candidate);
  if (peer.freeSlot === true) badges.push({ label: "Free slot", tone: "good" });
  else if (peer.queue !== null) badges.push({ label: `Queue ${peer.queue}`, tone: "muted" });
  return badges;
}
