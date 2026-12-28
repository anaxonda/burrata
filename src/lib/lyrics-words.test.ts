import { describe, expect, it } from "vitest";
import { detectLanguages, languageScript, longerWords, pieces, scriptOf, songLanguage } from "./lyrics-words";
import { personRows } from "./word-forms";

const words = (line: string, language: string) => pieces(line, language).filter(piece => piece.word).map(piece => piece.text);
const longer = (line: string, language: string, word: string) => { const list = pieces(line, language); return longerWords(list, list.findIndex(piece => piece.text === word)); };

describe("words of a line", () => {
  it("keeps contractions whole and gives the line back unchanged", () => {
    expect(words("J'aime l’amour, dell'acqua!", "fr")).toEqual(["J'aime", "l’amour", "dell'acqua"]);
    expect(words("I don't know 99 (yeah)", "en")).toEqual(["I", "don't", "know", "yeah"]);
    for (const line of ["  L’été — où ? ", "君の名は。", "", "사랑을 해요", "…"]) expect(pieces(line, "").map(piece => piece.text).join("")).toBe(line);
  });
  it("cuts Japanese, Chinese and Korean lines", () => {
    expect(words("昨日りんごを食べた", "ja").length).toBeGreaterThan(3);
    expect(words("我喜歡你", "zh")).toEqual(["我", "喜歡", "你"]);
    expect(words("너를 사랑해", "ko")).toEqual(["너를", "사랑해"]);
  });
  it("offers what is written together with a word first", () => {
    expect(longer("un arc-en-ciel.", "fr", "ciel")).toEqual(["arc-en-ciel"]);
    expect(longer("we're goin' home", "en", "goin")).toEqual(["goin'"]);
    expect(longer("deux mots", "fr", "deux")).toEqual([]);
    // The cutter makes 食|べた and 愛|し|てる of these.
    expect(longer("昨日食べた", "ja", "食")).toEqual(["食べた"]);
    expect(longer("昨日食べた", "ja", "べた")).toEqual(["食べた"]);
    expect(longer("愛してる", "ja", "てる")).toEqual(["愛してる", "してる"]);
    expect(longer("君は夢", "ja", "は")).toEqual(["君は夢", "君は", "は夢"]);
  });
  it("works without the browser's own word cutter", async () => {
    const own = Object.getOwnPropertyDescriptor(Intl, "Segmenter")!;
    Object.defineProperty(Intl, "Segmenter", { value: undefined, configurable: true });
    try {
      expect(pieces("L’amour, 12 fois!", "xx-none").filter(piece => piece.word).map(piece => [piece.text, piece.start])).toEqual([["L’amour", 0], ["fois", 12]]);
    } finally { Object.defineProperty(Intl, "Segmenter", own); }
  });
});

describe("the language of a song", () => {
  const samples: [string, string][] = [
    ["en", "I walk along the river and you are not with me\nAll that I want is to be in your light"],
    ["fr", "Je marche seul dans la ville\nEt tu n'es pas avec moi, c'est la vie"],
    ["es", "No sé por qué te quiero\nCuando la noche llega y tú no estás"],
    ["de", "Ich gehe durch die Nacht und du bist nicht bei mir\nWas ist das für ein Licht"],
    ["it", "Non so perché ti penso\nQuando la notte arriva e tu non sei con me"],
    ["pt", "Não sei por que eu te quero\nQuando a noite vem e você não está"],
    ["nl", "Ik loop door de straat en jij bent niet bij me\nWat is het stil in de nacht"],
    ["sv", "Jag går genom natten och du är inte här\nDet är så tyst när du har gått"],
    ["pl", "Nie wiem, co się dzieje, gdy jest noc\nTy i ja, tylko już nie ma cię"],
    ["tr", "Bu gece sen yoksun ve ben bir başıma\nNe var ne yok, her şey senin için"],
  ];
  it.each(samples)("is found from small words: %s", (language, text) => { expect(detectLanguages(text).latin).toBe(language); });
  it("is found from letters", () => {
    expect(detectLanguages("Σ'αγαπώ")).toEqual({ greek: "el" });
    expect(detectLanguages("Я тебя люблю, ты мой")).toEqual({ cyrillic: "ru" });
    expect(detectLanguages("Я тебе кохаю і їду")).toEqual({ cyrillic: "uk" });
    expect(detectLanguages("我喜歡你")).toEqual({ cjk: "zh" });
    expect(detectLanguages("夢の中")).toEqual({ cjk: "ja" });
  });
  it("is told apart in a song of two", () => {
    expect(detectLanguages("너를 사랑해\nAnd I love you, baby you are the one for me")).toEqual({ hangul: "ko", latin: "en" });
    expect([scriptOf("사랑"), scriptOf("love"), scriptOf("123"), languageScript("ko"), languageScript("fr")]).toEqual(["hangul", "latin", null, "hangul", "latin"]);
  });
  it("stays open when nothing tells", () => {
    for (const text of ["", "La la la", "Minä rakastan sinua aina ja ikuisesti", "Обичам те"]) expect(detectLanguages(text)).toEqual({});
  });
});

it("names the persons of a tense and leaves out those without a form", () => {
  const group = { name: "present", met: false, any: [], singular: [["suis"], [], ["est"]], plural: [["sommes"], [], []] };
  expect(personRows("fr", group)).toEqual([{ person: "je", forms: ["suis"] }, { person: "il/elle", forms: ["est"] }, { person: "nous", forms: ["sommes"] }]);
  expect(personRows("hi", group)[2]!.person).toBe("1 plural");
});

describe("the one language of a song", () => {
  const FR = ["Je t'aime et tu le sais", "Dans la nuit je pense à toi", "Il n'est pas là, il est parti", "Et moi je suis tout seul", "C'est la vie que nous avons", "Pour toi je ne dors plus"];
  const EN = ["I walk the road that leads to you", "And all the time it's on my mind", "Don't you know that I am here", "Just what you need when you are blue"];
  it("is told for a song in one language", () => {
    expect(songLanguage(FR)).toBe("fr");
    expect(songLanguage(EN)).toBe("en");
    expect(songLanguage(["Θέλω να σε δω απόψε", "Μην μου λες πως φεύγεις"])).toBe("el");
    expect(songLanguage(["きみのなまえをよぶ", "あいしてるとつたえたい"])).toBe("ja");
    // One English word does not make it a mix.
    expect(songLanguage([...FR, "Baby"])).toBe("fr");
  });
  it("is left open for a mix of languages", () => {
    expect(songLanguage([...FR, ...EN])).toBeNull();
    expect(songLanguage(["사랑해 너를 정말로", "Baby I love you tonight", "나의 마음을 받아줘"])).toBeNull();
  });
  it("is left open for romanised lyrics and languages that are not told apart", () => {
    expect(songLanguage(["Kalimanko, Denko mari, hubava,", "do sega si mi bila, Denko mari, kalimana,", "ot sega nasetne, Denko mari, parvo libe.", "Izgori me, Denko mari, popari me,", "ta me stori, Denko mari, suho darvo"])).toBeNull();
    expect(songLanguage(["Kimi no na wa nan desu ka", "Boku wa koko ni iru yo", "Sora wo miagete, hitori de naita", "Itsuka mata aeru hi made"])).toBeNull();
    expect(songLanguage(["Main ghar ja raha hoon", "Baarish mein bheeg gaya mera chhata", "Tum kahan ho, chai thandi hai", "Kal phir milenge station par"])).toBeNull();
    expect(songLanguage(["Река тече през полето", "Къде си ти, момиче мило"])).toBeNull();
    expect(songLanguage(["今天早上我把雨伞忘在火车上了"])).toBeNull();
    expect(songLanguage(["La la la", "Oh oh"])).toBeNull();
    expect(songLanguage([])).toBeNull();
  });
});
