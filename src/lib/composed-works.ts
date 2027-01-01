/** Public MusicBrainz work and recording rows from the shared read tools. */
export interface WorkRef {
  mbid: string;
  title: string;
  workType: string | null;
  disambiguation: string | null;
}

export interface WorkCredit {
  mbid: string;
  name: string;
  joinPhrase: string;
}

export interface WorkPart {
  work: WorkRef;
  order: number | null;
  attributes: string[];
}

export interface WorkSummary extends WorkRef {
  composers: WorkCredit[];
  parents: WorkPart[];
  hasParts: boolean;
  catalogueNumbers: { catalogue: string; number: string; seriesMbid: string | null }[];
  relationsTruncated: boolean;
}

export interface WorkDetails extends WorkSummary {
  parts: WorkPart[];
}

export type WorkPerformerRole = "ensemble" | "conductor" | "performer";

export interface WorkPerformer {
  artist: WorkCredit;
  role: WorkPerformerRole;
  attributes: string[];
}

export interface WorkRecording {
  mbid: string;
  title: string;
  artists: WorkCredit[];
  performers?: WorkPerformer[];
  durationSeconds: number | null;
  disambiguation: string | null;
  firstReleaseDate: string | null;
  video: boolean;
  performances: { attributes: string[]; begin: string | null; end: string | null }[];
}

export interface WorkPage<T> {
  items: T[];
  sourceTotal: number;
  hasMore: boolean;
  nextOffset: number | null;
}

export type WorkBrowserSnapshot = {
  opened: boolean;
  works: WorkSummary[];
  worksOffset: number | null;
  worksError: boolean;
  openedWork: Pick<WorkRef, "mbid" | "title"> | null;
  history: Pick<WorkRef, "mbid" | "title">[];
  detail: WorkDetails | null;
  detailError: boolean;
  recordings: WorkRecording[];
  recordingOffset: number | null;
  recordingsOpened: boolean;
  recordingsError: boolean;
  performerQuery: string;
  performerRole: WorkPerformerRole | "any";
};

export function canonicalMusicBrainzId(value: string | null | undefined): string | null {
  return value && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(value) ? value.toLowerCase() : null;
}

export function musicBrainzPage(kind: "work" | "artist" | "recording", value: string): string | null {
  const id = canonicalMusicBrainzId(value);
  return id ? `https://musicbrainz.org/${kind}/${id}` : null;
}

export function imslpSearchUrl(composer: string | null | undefined, work?: string | null): string | null {
  const subject = (value: string | null | undefined) => {
    const name = value?.trim() ?? "";
    return name && !/[\u0000-\u001f\u007f]/u.test(name)
      && !/(?:https?:\/\/|file:\/|[a-z]:[\\/]|(?:^|\s)[\\/][^\s]+[\\/])/i.test(name)
      ? Array.from(name).slice(0, 180).join("") : "";
  };
  const query = [subject(composer), subject(work)].filter(Boolean).join(" ");
  if (!query) return null;
  const url = new URL("https://imslp.org/index.php");
  url.searchParams.set("title", "Special:Search");
  url.searchParams.set("search", query);
  return url.href;
}
