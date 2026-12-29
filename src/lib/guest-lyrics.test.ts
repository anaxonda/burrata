// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HttpTransport } from "./http-transport";
import { guestLyricsChoice, rememberGuestLyrics, guestPaste, setGuestPaste } from "./guest-lyrics";

describe("a guest's own lyrics choice", () => {
  beforeEach(() => localStorage.clear());
  const song = { trackName: "Song", artistName: "Band", durationSeconds: 200.4 };

  it("is found again for the same song only", () => {
    rememberGuestLyrics(localStorage, song, "12");
    rememberGuestLyrics(localStorage, { ...song, durationSeconds: 300 }, "13");
    expect(guestLyricsChoice(localStorage, { trackName: " song ", artistName: "BAND", durationSeconds: 200 })).toBe("12");
    expect(guestLyricsChoice(localStorage, { ...song, artistName: "Other" })).toBeNull();
    rememberGuestLyrics(localStorage, song, "14");
    expect(guestLyricsChoice(localStorage, song)).toBe("14");
  });

  it("keeps private text out of an older tab's candidate request", async () => {
    rememberGuestLyrics(localStorage, song, "12");
    setGuestPaste(localStorage, song, "Private draft");
    // b22b109a7 reads the matching value verbatim and sends it as candidateId.
    const rows: [string, string][] = JSON.parse(localStorage.getItem("burrata.guest.lyrics") ?? "[]");
    const candidateId = rows.find(([key]) => key === "song\nband\n200")?.[1];
    const fetchMock = vi.fn().mockResolvedValue(Response.json({ structuredContent: { result: {} }, isError: false, content: [] }));
    const http = new HttpTransport({ fetch: fetchMock, guest: true });
    await http.call("select_current_track_lyric_candidate", { visibleTrack: song, scopeId: "guest", candidateId });
    expect(JSON.parse(fetchMock.mock.calls[0][1].body).arguments.candidateId).toBeUndefined();
    expect(JSON.stringify(fetchMock.mock.calls)).not.toContain("Private draft");
    expect(guestPaste(localStorage, song)?.pastedText).toBe("Private draft");
  });

  it("returns to automatic lookup after removing a paste over a candidate", () => {
    rememberGuestLyrics(localStorage, song, "12");
    setGuestPaste(localStorage, song, "Draft");
    setGuestPaste(localStorage, song, undefined, "Draft");
    expect(guestPaste(localStorage, song)).toBeNull();
    expect(guestLyricsChoice(localStorage, song)).toBeNull();
  });

  it("keeps a paste through 201 other choices until a replacement succeeds", () => {
    setGuestPaste(localStorage, song, "My words");
    for (let i = 0; i < 201; i++) rememberGuestLyrics(localStorage, { ...song, trackName: String(i) }, String(i));
    expect(guestPaste(localStorage, song)?.pastedText).toBe("My words");
    rememberGuestLyrics(localStorage, song, "42", "My words");
    expect(guestPaste(localStorage, song)).toBeNull();
    expect(guestLyricsChoice(localStorage, song)).toBe("42");
  });

  it("keeps a paste local and follows the recognised radio song across timing updates", () => {
    const radio = { ...song, radio:true, durationSeconds:0 };
    setGuestPaste(localStorage,radio,"[00:02][00:04]Example");
    expect(guestLyricsChoice(localStorage,radio)).toBeNull();
    expect(guestPaste(localStorage,{...radio,durationSeconds:200})?.lines?.map(l=>l.timeSeconds)).toEqual([2,4]);
    expect(guestPaste(localStorage,{...radio,trackName:"Next"})).toBeNull();
    setGuestPaste(localStorage,radio,"Example","[00:02][00:04]Example");
    expect(guestPaste(localStorage,radio)?.plainLyrics).toBe("Example");
    setGuestPaste(localStorage,radio,undefined,"Example");
    expect(guestPaste(localStorage,radio)).toBeNull();
  });

  it("ignores songs without a name and damaged storage", () => {
    rememberGuestLyrics(localStorage, { trackName: "", artistName: "Band" }, "1");
    expect(localStorage.length).toBe(0);
    localStorage.setItem("burrata.guest.lyrics", "{broken");
    expect(guestLyricsChoice(localStorage, song)).toBeNull();
  });
});
