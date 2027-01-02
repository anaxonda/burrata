import { describe, expect, it } from "vitest";
import { concertYoutubeArgs, concertYoutubeLinks } from "./concert-youtube";

const context = { artist: "Example Artist", date: "1977-05-08", song: "First Song", venue: "Example Hall", city: "Example City, EX", setlist: ["Intro", "First Song", "Another Song", "Last Song"] };
const id = "fixture1234";
const url = `https://www.youtube.com/watch?v=${id}`;
const page = (...results: unknown[]) => ({ sourceId: "youtube", results });
const chapter = (title: string, startTime: number, endTime: number) => ({ title, startTime, endTime });

function video(candidate: Record<string, unknown> = {}, provenance: Record<string, unknown> = {}) {
  return {
    id: `youtube:${id}`, sourceId: "youtube", kind: "video", url,
    data: {
      providerId: id, provenance: {
        ...provenance, audioCandidate: {
          id: `youtube:${id}`, title: "Example Artist, 1977-05-08 Full Concert", durationSeconds: 4200,
          provider: "youtube", url, ...candidate,
        },
      },
    },
    track: { title: "Owner's alternate title", durationSeconds: 12300 },
  };
}

describe("concert YouTube links", () => {
  it("requests only a bounded video search and an explicitly selected canonical ID", () => {
    expect(concertYoutubeArgs(context)).toEqual({
      query: "full concert Example Artist 1977-05-08 First Song", sourceIds: ["youtube"], kinds: ["video"], limit: 6,
    });
    expect(concertYoutubeArgs(context, id)).toEqual({
      query: url, sourceIds: ["youtube"], kinds: ["video"], limit: 1, exactVideoUrl: true,
    });
    expect(concertYoutubeArgs(context, "fixture1234&list=secret")).toBeNull();
    expect(concertYoutubeArgs({ ...context, date: "1977-02-30" })).toBeNull();
    expect(concertYoutubeArgs({ ...context, artist: "https://www.youtube.com/playlist?list=playlist_id#" })?.query)
      .toMatch(/^full concert /);
  });

  it("accepts exact labels and show evidence, ignoring invalid, overlapping-label and duplicate starts", () => {
    const [result] = concertYoutubeLinks(page(video({ title: "Example Artist, Example Hall, 1977-05-08 Full Concert", chapters: [
      chapter("Intro", 0, 20),
      chapter("First Song (rehearsal)", 30, 90),
      chapter("Example Artist - First Song", 417, 713),
      chapter("first   song", 417, 713),
      chapter("First Song", 950, 1120),
      chapter("First Song", -5, 10),
      chapter("Another Song", 1200, 1500),
      chapter("First Song", 4199, 4201),
    ] })), context);
    expect(result).toEqual({
      id, title: "Example Artist, Example Hall, 1977-05-08 Full Concert", url, certain: true,
      marks: [{ seconds: 417, kind: "chapter" }, { seconds: 950, kind: "chapter" }],
    });
  });

  it("reads increasing, explicit song timestamps from a published description", () => {
    const description = "Complete concert tracklist\n0:00 Intro\n7:11 First Song\n1:02:13 Another Song";
    const [result] = concertYoutubeLinks(page(video(
      { title: "Example Artist Live in Example City (May 8, 1977)" }, { youtubeDescription: description },
    )), context, id);
    expect(result.marks).toEqual([{ seconds: 431, kind: "description" }]);

    for (const youtubeDescription of [
      "0:00 Intro\n7:11 First Song",
      "3:00 Intro\n7:11 First Song\n8:13 Another Song",
      "0:00 Intro\n7:11 First Song\n0:00 Unrelated list",
      "0:00 Intro\n7:11 First Song\n1:11:09 Outside",
      "0:00 Intro\n7:11 First Song (rehearsal)\n8:13 Another Song",
    ]) {
      expect(concertYoutubeLinks(page(video({ title: "Example Artist Example Hall 1977-05-08" }, { youtubeDescription })), context)[0].marks).toEqual([]);
    }
  });

  it("shows only untimed possible videos for uncertain date, duration, or song matches", () => {
    const chapters = [chapter("First Song", 417, 713)];
    for (const metadata of [
      { title: "Example Artist live 05/08/1977", chapters },
      { title: "Example Artist live 1977-05-08 — First Song", chapters },
      { title: "Example Artist Live 1977-05-18", chapters },
      { chapters, durationSeconds: null },
      { chapters: [chapter("Another Song", 417, 713)] },
    ]) {
      expect(concertYoutubeLinks(page(video(metadata)), context)[0]).toMatchObject({ url, marks: [] });
    }
  });

  it("calls it the same concert only with artist, date and place, and never for two possible concerts", () => {
    const certain = (title: string, extra: Partial<typeof context> & { sameDay?: number } = {}) =>
      concertYoutubeLinks(page(video({ title })), { ...context, ...extra })[0]?.certain;
    expect(certain("Example Artist Example Hall 1977-05-08")).toBe(true);
    expect(certain("Example Artist 8 May 1977 Example City")).toBe(true);
    expect(certain("Example Artist 1977-05-08 Full Concert")).toBe(false);
    expect(certain("Example Artist Example Hall 1977-05-09 live")).toBe(false);
    expect(certain("Example Artist Example Hall 1977-05-08 late show")).toBe(false);
    expect(certain("Example Artist Example Hall 1977-05-08", { sameDay: 2 })).toBe(false);
    expect(certain("Example Artist Example Hall Festival 1977-05-08")).toBe(false);
  });

  it("reads a numeric date only when it can mean nothing else", () => {
    const certain = (written: string, extra: { date?: string; swappedListed?: boolean } = {}) =>
      concertYoutubeLinks(page(video({ title: `Example Artist Example Hall ${written} live` })), { ...context, ...extra })[0]?.certain;
    expect(certain("1977 5 8")).toBe(true);
    expect(certain("1977.05.08")).toBe(true);
    expect(certain("1977 08 05")).toBe(false);
    // One order only: there is no month 31.
    expect(certain("12/31/95", { date: "1995-12-31" })).toBe(true);
    expect(certain("31.12.1995", { date: "1995-12-31" })).toBe(true);
    expect(certain("7.7.77", { date: "1977-07-07" })).toBe(true);
    // 5/8 can be May or August: only when the artist is known to have no concert on the other date.
    expect(certain("5/8/1977")).toBe(false);
    expect(certain("5/8/1977", { swappedListed: true })).toBe(false);
    expect(certain("5/8/1977", { swappedListed: false })).toBe(true);
    expect(certain("8.5.77", { swappedListed: false })).toBe(true);
    expect(certain("5/8/1978", { swappedListed: false })).toBe(false);
    expect(certain("15/8/1977", { swappedListed: false })).toBe(false);
  });

  it("gives no song times unless three titles follow the setlist in order", () => {
    const title = "Example Artist Example Hall 1977-05-08";
    const marks = (youtubeDescription: string) => concertYoutubeLinks(page(video({ title }, { youtubeDescription })), context)[0].marks;
    expect(marks("0:00 Intro\n7:11 First Song\n9:00 Another Song")).toHaveLength(1);
    // Another order, and titles the setlist does not have.
    expect(marks("0:00 Another Song\n7:11 First Song\n9:00 Intro")).toEqual([]);
    expect(marks("0:00 Talk\n7:11 First Song\n9:00 Encore")).toEqual([]);
  });

  it("drops non-public or mismatched identities before rendering any link", () => {
    const valid = video();
    expect(concertYoutubeLinks(page(
      { ...valid, url: "https://youtube.example/watch?v=fixture1234" },
      { ...valid, kind: "playlist" },
      { ...valid, data: { ...valid.data, providerId: "other123456" } },
      video({ id: "youtube:other123456" }),
      video({ title: "Another Example Artists Live 1977-05-08" }),
      video({ title: "Example Artist Tribute 1977-05-08" }),
      video({}, { youtubeUpcoming: true }),
    ), context)).toEqual([]);
    expect(concertYoutubeLinks(page(valid), context, "other123456")).toEqual([]);
  });
});
