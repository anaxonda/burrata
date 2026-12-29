// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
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

  it("keeps a paste local and follows the recognised radio song across timing updates", () => {
    const radio = { ...song, radio:true, durationSeconds:0 };
    setGuestPaste(localStorage,radio,"[00:02][00:04]Example");
    expect(guestLyricsChoice(localStorage,radio)).toBeNull();
    expect(guestPaste(localStorage,{...radio,durationSeconds:200})?.lines?.map(l=>l.timeSeconds)).toEqual([2,4]);
    expect(guestPaste(localStorage,{...radio,trackName:"Next"})).toBeNull();
    setGuestPaste(localStorage,radio,"Example");
    expect(guestPaste(localStorage,radio)?.plainLyrics).toBe("Example");
    setGuestPaste(localStorage,radio);
    expect(guestPaste(localStorage,radio)).toBeNull();
  });

  it("ignores songs without a name and damaged storage", () => {
    rememberGuestLyrics(localStorage, { trackName: "", artistName: "Band" }, "1");
    expect(localStorage.length).toBe(0);
    localStorage.setItem("burrata.guest.lyrics", "{broken");
    expect(guestLyricsChoice(localStorage, song)).toBeNull();
  });
});
