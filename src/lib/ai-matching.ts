import type { AiMatching, AiMatchingAsk, Candidate } from "./types";

export const defaultAiMatching: AiMatching = { enabled: false, ask: "asNeeded", askAfterSeconds: 8, playAfterSeconds: 10 };

const ASK_SECONDS = [1, 2, 3, 5, 8, 12, 20];
const PLAY_SECONDS = [3, 5, 8, 10, 15, 20];

/** The last second that can take effect: a search ends after the start timeout (at most 30 s), and
 * an answer and the start of its song need the last five. */
export function aiMatchingLimit(startTimeoutSeconds: number | null | undefined): number {
  return Math.min(startTimeoutSeconds || 30, 30) - 5;
}

const seconds = (value: number) => `${value} ${value === 1 ? "second" : "seconds"}`;
/** `value` is shown as "Custom" when it is none of the listed times. */
function secondsOptions(listed: readonly number[], limit: number, value: number | null, standard?: number) {
  const known = listed.filter(option => option <= limit);
  return [
    ...known.map(option => ({ value: String(option), label: `After ${seconds(option)}` + (option === standard ? " (default)" : "") })),
    value === null || known.includes(value) ? { value: "custom", label: "Custom…" } : { value: "custom", label: `Custom: after ${seconds(value)}` },
  ];
}

export function askOptions(value: AiMatching, limit: number) {
  const times = secondsOptions(ASK_SECONDS, limit, value.ask === "afterSeconds" ? value.askAfterSeconds : null);
  return [{ value: "asNeeded", label: "Right away if nothing fits (default)" }, ...times.slice(0, -1), { value: "onlyWhenNothingMatches", label: "Only after the normal search has failed" }, times[times.length - 1]];
}
export function playOptions(value: AiMatching, limit: number) {
  return secondsOptions(PLAY_SECONDS, limit, value.playAfterSeconds, 10);
}
/** The option that is current. */
export function askChoice(value: AiMatching, limit: number): string {
  if (value.ask !== "afterSeconds") return value.ask;
  return ASK_SECONDS.includes(value.askAfterSeconds) && value.askAfterSeconds <= limit ? String(value.askAfterSeconds) : "custom";
}
export function playChoice(value: AiMatching, limit: number): string {
  return PLAY_SECONDS.includes(value.playAfterSeconds) && value.playAfterSeconds <= limit ? String(value.playAfterSeconds) : "custom";
}

/** Saved times as they take effect with this start timeout. */
export function withinLimit(value: AiMatching, limit: number): AiMatching {
  return { ...value, askAfterSeconds: Math.min(value.askAfterSeconds, limit), playAfterSeconds: Math.min(value.playAfterSeconds, limit) };
}

export type Correction = { value: AiMatching; note: string };

/** Typed seconds: a whole number in the range, or null when there is no number to use. */
export function typedSeconds(text: string, limit: number): { seconds: number; corrected: boolean } | null {
  const number = Number(text.trim().replace(",", "."));
  if (!text.trim() || !Number.isFinite(number)) return null;
  const whole = Math.min(limit, Math.max(1, Math.round(number)));
  return { seconds: whole, corrected: whole !== number };
}

/** A match cannot play before the AI is asked: the other time moves along, and `note` says so. */
export function withAsk(value: AiMatching, ask: AiMatchingAsk, askAfterSeconds = value.askAfterSeconds): Correction {
  const next = { ...value, ask, askAfterSeconds };
  if (ask !== "afterSeconds" || next.playAfterSeconds >= askAfterSeconds) return { value: next, note: "" };
  return { value: { ...next, playAfterSeconds: askAfterSeconds }, note: `Moved to ${seconds(askAfterSeconds)}: a match can't play before AI matching starts.` };
}
export function withPlay(value: AiMatching, playAfterSeconds: number): Correction {
  if (value.ask !== "afterSeconds" || playAfterSeconds >= value.askAfterSeconds) return { value: { ...value, playAfterSeconds }, note: "" };
  return { value: { ...value, playAfterSeconds: value.askAfterSeconds }, note: `Set to ${seconds(value.askAfterSeconds)}: a match can't play before AI matching starts.` };
}

export function matchedByAi(candidate: Pick<Candidate, "sourceMetadata"> | null | undefined): boolean {
  return candidate?.sourceMetadata?.aiMatched === true;
}

export const aiUnavailable = "AI matching isn't available right now.";

export function matchingNotice(host: boolean, detail?: string) {
  return host && detail ? detail : aiUnavailable;
}
