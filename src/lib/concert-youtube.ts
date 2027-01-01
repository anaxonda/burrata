import { call } from "./api";
import { validChapterRange } from "./chapters";
import { ProviderReadCancellation } from "./provider-read-cancellation";
import { boundedDescription, validYoutubeDescriptionId } from "./youtube-description";

export type ConcertYoutubeContext = { artist: string; date: string; song: string };
export type ConcertYoutubeLink = {
  id: string;
  title: string;
  url: string;
  marks: { seconds: number; kind: "chapter" | "description" }[];
};
/** Only bounded public links and user-entered text belong in navigation history. */
export type ConcertYoutubeState = {
  song: string;
  results: ConcertYoutubeLink[];
  checked: string[];
  complete: boolean;
};
type SearchArgs = { query: string; sourceIds: ["youtube"]; kinds: ["video"]; limit: number; exactVideoUrl?: true };
export type ConcertYoutubeRead = (args: SearchArgs, signal: AbortSignal) => Promise<unknown>;
export const CONCERT_YOUTUBE_LIMIT = 6;
const MAX_CHAPTERS = 200;
const MAX_MARKS = 4;
const months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

export function concertYoutubeReader(): ConcertYoutubeRead {
  const reads = new ProviderReadCancellation(call);
  return (args, signal) => reads.read("search_source", args, signal);
}

function youtubeUrl(id: string): string {
  return `https://www.youtube.com/watch?v=${id}`;
}

export function concertYoutubeArgs(context: ConcertYoutubeContext, id?: string): SearchArgs | null {
  if (id !== undefined) {
    return validYoutubeDescriptionId(id)
      ? { query: youtubeUrl(id), sourceIds: ["youtube"], kinds: ["video"], limit: 1, exactVideoUrl: true }
      : null;
  }
  const { artist, date, song } = context;
  if (!artist.trim() || !song.trim() || !showDates(date).length) return null;
  // A fixed text prefix keeps untrusted artist and song labels out of URL lookup paths.
  const query = `full concert ${artist.trim()} ${date} ${song.trim()}`;
  if (Array.from(query).length > 500) return null;
  return { query, sourceIds: ["youtube"], kinds: ["video"], limit: CONCERT_YOUTUBE_LIMIT };
}

function showDates(value: string): string[] {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return [];
  const [, year, month, day] = match;
  const date = new Date(value + "T00:00:00Z");
  const name = months[Number(month) - 1];
  if (!name || !Number.isFinite(date.valueOf()) || date.toISOString().slice(0, 10) !== value) return [];
  return [value, ...[name, name.slice(0, 3)].flatMap(label => [
    `${label} ${Number(day)} ${year}`, `${Number(day)} ${label} ${year}`,
    `${label} ${day} ${year}`, `${day} ${label} ${year}`,
  ])];
}

function label(value: string): string {
  return value.normalize("NFC").trim().toLowerCase().replace(/\s+/g, " ");
}

function words(value: string): string {
  return ` ${label(value).replace(/[^\p{L}\p{N}]+/gu, " ").trim()} `;
}

function showsDate(value: string, date: string): boolean {
  // Keep the year-first delimiter and do not interpret locale-dependent numeric dates.
  const numeric = value.replace(/(\d{4})[/.](\d{2})[/.](\d{2})/g, "$1-$2-$3");
  return showDates(date).some((form, index) => index === 0
    ? new RegExp(`(^|[^\\d])${form}($|[^\\d])`).test(numeric)
    : words(value).includes(words(form)));
}

type Mark = ConcertYoutubeLink["marks"][number];
type NamedMark = { title: string; start: number };

function markedSong(context: ConcertYoutubeContext, value: string): boolean {
  const title = label(value);
  const song = label(context.song);
  const artist = label(context.artist);
  return title === song || title === `${artist} - ${song}` || title === `${song} - ${artist}`;
}

function fields(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function descriptionMarks(description: string, duration: number): NamedMark[] {
  const marks: NamedMark[] = [];
  for (const line of description.split(/\r?\n/)) {
    const match = /^\s*(\d{1,3}:[0-5]\d(?::[0-5]\d)?)\s+(?:[-–—]\s+)?(\S.*)$/.exec(line);
    if (!match) continue;
    const start = match[1].split(":").reduce((sum, part) => sum * 60 + Number(part), 0);
    if (start >= duration || (marks.length ? start <= marks[marks.length - 1].start : start !== 0) ||
        marks.length >= MAX_CHAPTERS) return [];
    marks.push({ title: match[2], start });
  }
  return marks.length >= 3 ? marks : [];
}

function chapterMarks(value: unknown, duration: number): NamedMark[] {
  if (!Array.isArray(value) || value.length > MAX_CHAPTERS) return [];
  return value.flatMap(item => {
    const chapter = fields(item);
    return typeof chapter?.title === "string" && typeof chapter.startTime === "number" &&
      typeof chapter.endTime === "number" && validChapterRange({ startTime: chapter.startTime, endTime: chapter.endTime }, duration)
      ? [{ title: chapter.title, start: chapter.startTime }] : [];
  });
}

export function concertYoutubeLinks(response: unknown, context: ConcertYoutubeContext, expectedId?: string): ConcertYoutubeLink[] {
  const page = fields(response);
  if (page?.sourceId !== "youtube" || !Array.isArray(page.results)) return [];
  const links = new Map<string, ConcertYoutubeLink>();
  for (const item of page.results.slice(0, CONCERT_YOUTUBE_LIMIT)) {
    const row = fields(item);
    const data = fields(row?.data);
    const id = data?.providerId;
    if (row?.kind !== "video" || row.sourceId !== "youtube" || typeof id !== "string" ||
        !validYoutubeDescriptionId(id) || (expectedId && id !== expectedId) || links.has(id) ||
        row.id !== `youtube:${id}` || row.url !== youtubeUrl(id)) continue;

    // Use the provider result's metadata, never the merged local Track cache.
    const provenance = fields(data?.provenance);
    const candidate = fields(provenance?.audioCandidate);
    if (candidate?.provider !== "youtube" || candidate.id !== row.id || candidate.url !== row.url ||
        provenance?.youtubeUpcoming === true || typeof candidate.title !== "string" ||
        candidate.title.length > 500) continue;
    const { title, durationSeconds } = candidate;
    const titleWords = words(title);
    const artistWords = words(context.artist);
    const exactDate = showsDate(title, context.date);
    if (!artistWords.trim() || !titleWords.includes(artistWords) ||
        (!exactDate && !/\b(live|concert|show|set)\b/i.test(title)) ||
        /\b(tribute|karaoke|reaction|remix)\b/i.test(title)) continue;

    const marks: Mark[] = [];
    if (exactDate && typeof durationSeconds === "number" && Number.isFinite(durationSeconds) && durationSeconds > 0) {
      const chapters = chapterMarks(candidate.chapters, durationSeconds);
      const description = boundedDescription(provenance?.youtubeDescription);
      const kind = chapters.length ? "chapter" : "description";
      const timeline = chapters.length ? chapters : description ? descriptionMarks(description, durationSeconds) : [];
      const fullShowLabel = /\b(full|complete) (concert|show|performance|set)\b/i.test(title);
      const multiSongTimeline = new Set(timeline.map(entry => label(entry.title))).size >= 3;
      if (fullShowLabel || multiSongTimeline) {
        for (const entry of timeline) {
          const seconds = Math.floor(entry.start);
          if (!Number.isSafeInteger(seconds) || !markedSong(context, entry.title) ||
              marks.some(mark => mark.seconds === seconds) ||
              timeline.some(other => Math.floor(other.start) === seconds && !markedSong(context, other.title))) continue;
          marks.push({ seconds, kind });
          if (marks.length === MAX_MARKS) break;
        }
      }
      marks.sort((a, b) => a.seconds - b.seconds);
    }
    links.set(id, { id, title, url: youtubeUrl(id), marks });
  }
  return [...links.values()].sort((a, b) => Number(!!b.marks.length) - Number(!!a.marks.length));
}
