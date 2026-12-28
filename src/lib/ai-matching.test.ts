import { describe, expect, it } from "vitest";
import { aiMatchingAskOptions, aiMatchingPlayOptions, defaultAiMatching, matchedByAi, withAskAfter } from "./ai-matching";

describe("AI matching settings", () => {
  it("is off by default and always plays later than it asks", () => {
    expect(defaultAiMatching.enabled).toBe(false);
    for (const { value } of aiMatchingAskOptions) {
      for (const playAfterSeconds of [8, 10, 15]) {
        const next = withAskAfter({ enabled: true, askAfterSeconds: 3, playAfterSeconds }, value);
        expect(next.playAfterSeconds).toBeGreaterThan(next.askAfterSeconds);
        expect(aiMatchingPlayOptions(value).map(option => option.value)).toContain(next.playAfterSeconds);
      }
    }
    expect(withAskAfter({ enabled: true, askAfterSeconds: 8, playAfterSeconds: 10 }, 12).playAfterSeconds).toBe(15);
  });
  it("knows a source the AI chose", () => {
    expect(matchedByAi({ sourceMetadata: { aiMatched: true } })).toBe(true);
    expect(matchedByAi({ sourceMetadata: { playbackOnly: true } })).toBe(false);
    expect(matchedByAi(null)).toBe(false);
  });
});
