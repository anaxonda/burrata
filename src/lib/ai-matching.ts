import type { AiMatching, Candidate } from "./types";

export const defaultAiMatching: AiMatching = { enabled: false, askAfterSeconds: 8, playAfterSeconds: 10 };

/** 0 asks only when the normal search has refused everything. */
export const aiMatchingAskOptions = [
  { value: 3, label: "3 seconds" },
  { value: 5, label: "5 seconds" },
  { value: 8, label: "8 seconds" },
  { value: 12, label: "12 seconds" },
  { value: 0, label: "Only when nothing matches" },
] as const;

const PLAY_AFTER = [8, 10, 15];

/** Its match can only play later than the question was asked. */
export function aiMatchingPlayOptions(askAfterSeconds: number): { value: number; label: string }[] {
  return PLAY_AFTER.filter(seconds => seconds > askAfterSeconds).map(seconds => ({ value: seconds, label: `${seconds} seconds` }));
}

export function withAskAfter(value: AiMatching, askAfterSeconds: number): AiMatching {
  const later = aiMatchingPlayOptions(askAfterSeconds).map(option => option.value);
  return { ...value, askAfterSeconds, playAfterSeconds: later.includes(value.playAfterSeconds) ? value.playAfterSeconds : later[0]! };
}

export function matchedByAi(candidate: Pick<Candidate, "sourceMetadata"> | null | undefined): boolean {
  return candidate?.sourceMetadata?.aiMatched === true;
}
