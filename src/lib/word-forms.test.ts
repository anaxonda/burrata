import { describe, expect, it } from "vitest";
import type { FoundWord } from "./dictionaries";
import { wordSenses } from "./word-forms";

const word = (entries: [string, string | undefined, string[]][], senses: [string, string[]][]): FoundWord => ({
  word: "x", page: "", tables: [], examples: [],
  entries: entries.map(([kind, base, forms]) => ({ word: "suis", kind, ...(base ? { base } : {}), forms })),
  senses: senses.map(([base, meanings]) => ({ word: base, kind: "Verb", meanings, of: base })),
});
const lines = (found: FoundWord) => wordSenses(found).map(sense => [sense.word, sense.grammar, sense.old]);

describe("the meanings of a word", () => {
  it("each say how the word is a form of it, old words last", () => {
    expect(lines(word([
      ["Verb", "estre", []],
      ["Verb", "être", ["first-person singular present indicative of être"]],
      ["Verb", "suivre", ["first/second-person singular present indicative of suivre", "second-person singular present imperative of suivre"]],
    ], [["estre", ["archaic spelling of être"]], ["être", ["to be"]], ["suivre", ["to follow"]]]))).toEqual([
      ["être", "suis: 1st person singular present indicative of être", false],
      ["suivre", "suis: 1st/2nd person singular present indicative; 2nd person singular present imperative of suivre", false],
      ["estre", "suis: form of estre", true],
    ]);
  });
  it("sort out forms that name another base, and glosses after a base", () => {
    expect(lines(word([
      ["Verb", "ir", ["third-person singular preterite indicative of ir", "third-person singular preterite indicative of ser"]], ["Verb", "ser", []],
    ], [["ir", ["to go"]], ["ser", ["to be"]]])).map(line => line[1])).toEqual(["suis: 3rd person singular preterite indicative of ir", "suis: 3rd person singular preterite indicative of ser"]);
    expect(lines(word([["Verb", "laufen 'to run'", ["third-person singular present of laufen 'to run'"]], ["Verb", "laufen", []]], [["laufen", ["to walk"]]]))[0]![1]).toBe("suis: 3rd person singular present of laufen");
    expect(lines(word([["Verb", "lieben", ["inflection of lieben: singular imperative"]]], [["lieben", ["to love"]]]))[0]![1]).toBe("suis: singular imperative");
  });
  it("show an old word when it is all there is", () => {
    expect(lines(word([], [["estre", ["(obsolete) to be"]]]))).toEqual([["estre", "", false]]);
  });
});
