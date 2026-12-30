import { describe, expect, it } from "vitest";
import { matchingNotice, aiMatchingLimit, askChoice, askOptions, defaultAiMatching, matchedByAi, playChoice, playOptions, typedSeconds, withAsk, withinLimit, withPlay } from "./ai-matching";

const at = (askAfterSeconds: number, playAfterSeconds: number) => ({ enabled: true, ask: "afterSeconds" as const, askAfterSeconds, playAfterSeconds });

describe("AI matching settings", () => {
  it("is off by default and asks as soon as needed", () => {
    expect(defaultAiMatching).toEqual({ enabled: false, ask: "asNeeded", askAfterSeconds: 8, playAfterSeconds: 10 });
    expect(askChoice(defaultAiMatching, 25)).toBe("asNeeded");
    expect(playChoice(defaultAiMatching, 25)).toBe("10");
  });
  it("offers the times that can take effect, and a custom one", () => {
    expect([20, 30, 45, undefined].map(aiMatchingLimit)).toEqual([15, 25, 25, 25]);
    expect(askOptions(defaultAiMatching, 25).map(option => option.value)).toEqual(["asNeeded", "1", "2", "3", "5", "8", "12", "20", "onlyWhenNothingMatches", "custom"]);
    expect(playOptions(defaultAiMatching, 25).map(option => option.value)).toEqual(["3", "5", "8", "10", "15", "20", "custom"]);
    expect(askOptions(defaultAiMatching, 15).map(option => option.value)).not.toContain("20");
    expect(askChoice(at(1, 10), 25)).toBe("1");
    expect(askOptions(at(7, 10), 25).pop()).toEqual({ value: "custom", label: "Custom: after 7 seconds" });
    expect(askChoice(at(7, 10), 25)).toBe("custom");
    expect(withinLimit(at(20, 20), 15)).toEqual(at(15, 15));
  });
  it("corrects typed seconds and refuses only what is no number", () => {
    const typed = (text: string) => typedSeconds(text, 25);
    expect(typed("7")).toEqual({ seconds: 7, corrected: false });
    expect(["0", "-3", "99", "2.6"].map(typed)).toEqual([1, 1, 25, 3].map(seconds => ({ seconds, corrected: true })));
    expect(["", "  ", "abc"].map(typed)).toEqual([null, null, null]);
  });
  it("never plays before it asks, and says what was changed", () => {
    expect(withAsk(at(3, 5), "afterSeconds", 5)).toEqual({ value: at(5, 5), note: "" });
    expect(withAsk(at(3, 5), "afterSeconds", 12)).toEqual({ value: at(12, 12), note: expect.stringContaining("12 seconds") });
    expect(withPlay(at(8, 10), 3)).toEqual({ value: at(8, 8), note: expect.stringContaining("8 seconds") });
    expect(withPlay({ ...at(8, 10), ask: "asNeeded" }, 3).value.playAfterSeconds).toBe(3);
  });
  it("knows a source the AI chose", () => {
    expect(matchedByAi({ sourceMetadata: { aiMatched: true } })).toBe(true);
    expect(matchedByAi({ sourceMetadata: { playbackOnly: true } })).toBe(false);
    expect(matchedByAi(null)).toBe(false);
  });
});

it("never includes host key details for guests", () => {
  const issue = "AI matching couldn't help: your AI key is missing or invalid.";
  expect(matchingNotice(false, issue)).toBe("AI matching isn't available right now.");
  expect(matchingNotice(true, issue)).toBe(issue);
});
