// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { mainLanguage } from "./lyrics-words";
import { rememberSongLanguages, sameLanguage, songLanguageChoice, songLanguagesKey, translationTarget } from "./translation-target";

const ENGLISH = ["I was walking in the rain and you were there", "All that we have is the road and the light", "Do not tell me what you want", "I will be with you when the night is over"];
const SPANISH = ["Yo no sé qué hacer con el corazón", "Porque la noche está muy fría y tú no estás", "Quiero que vuelvas a mi lado"];

describe("what a song is translated into", () => {
  it.each([
    ["another language", "fr", { main: "en", last: "sv" }, null, "en"],
    ["the main language, one used before", "en", { main: "en", last: "sv" }, null, "sv"],
    ["the main language, a fixed one", "en", { main: "en", second: "de", last: "sv" }, null, "de"],
    ["the main language, nothing chosen yet", "en", { main: "en" }, null, null],
    ["not certain", null, { main: "en", second: "de", last: "sv" }, null, "en"],
    ["chosen by hand for this song", "en", { main: "en", second: "de", last: "sv" }, "ja", "ja"],
    ["chosen by hand, another language", "fr", { main: "en", second: "de" }, "it", "it"],
    ["a regional main language", "en", { main: "en-GB", last: "fr" }, null, "fr"],
    ["last used is a region of the main one", "en", { main: "en-GB", last: "en-US" }, null, null],
    ["fixed one is the main one", "fr", { main: "fr", second: "fr-CA", last: "en" }, null, "en"],
    ["a language by name", "fr", { main: "French", last: "en" }, null, "en"],
    ["the region of the target is kept", "en", { main: "pt-BR", last: "fr" }, null, "pt-BR"],
  ] as const)("%s", (_, song, settings, chosen, expected) => { expect(translationTarget(song, settings, chosen)).toBe(expected); });
  it("knows regions and names as one language", () => {
    expect(sameLanguage("en-GB", "en-US")).toBe(true);
    expect(sameLanguage("English", "en")).toBe(true);
    expect(sameLanguage("pt-BR", "es")).toBe(false);
  });
});

describe("the main language of a song", () => {
  it.each([
    ["English", ENGLISH, "en"],
    ["Spanish", SPANISH, "es"],
    ["Spanish with one English line", [...SPANISH, "I love you baby"], "es"],
    ["Korean with an English hook", ["나는 너를 사랑해 오늘 밤도", "우리 함께 걸어가자 이 길을", "잊지 마 우리의 약속을", "Oh baby tonight"], "ko"],
    ["Chinese", ["我们一起走在这条长长的路上直到天亮", "你说你会永远在我身边"], "zh"],
    ["romanised Japanese", ["Kimi ga suki da to sakebitai", "Ashita wo kaete miyou", "Koori tsuite yuku toki wo"], null],
    ["half and half", [...ENGLISH.slice(0, 1), "나는 너를 사랑해 오늘 밤도 함께"], null],
  ])("%s", (_, lines, expected) => { expect(mainLanguage(lines)?.language ?? null).toBe(expected); });
  it("does not judge a few sounds", () => { expect(mainLanguage(["Oh la la", "Hey hey"])).toBeNull(); });
});

describe("the choice for one song", () => {
  beforeEach(() => localStorage.clear());
  it("is kept for the song, not for others", () => {
    rememberSongLanguages({ title: "Song", artist: "Artist" }, { target: "sv", source: { latin: "es" } });
    expect(songLanguageChoice({ title: " song", artist: "ARTIST" })).toEqual({ target: "sv", source: { latin: "es" } });
    expect(songLanguageChoice({ title: "Other", artist: "Artist" })).toEqual({});
  });
  it("is not kept for a song without a name, nor read from a broken store", () => {
    rememberSongLanguages({ title: "", artist: "" }, { target: "sv" });
    expect(localStorage.getItem(songLanguagesKey)).toBeNull();
    localStorage.setItem(songLanguagesKey, "{");
    expect(songLanguageChoice({ title: "Song", artist: "Artist" })).toEqual({});
  });
});
