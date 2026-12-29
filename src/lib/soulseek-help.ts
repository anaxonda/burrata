import type { Candidate } from "./types";

/** Only update the open chooser. Keep the hint out of selection, jobs and saved candidates. */
export async function requestSoulseekHelp(
  find: () => Promise<(Candidate & { aiSuggestion?: boolean })[]>,
  current: () => boolean,
  show: (rows: Candidate[], suggestion?: string) => void,
) {
  const result = await find().catch(() => undefined);
  if (!result || !current()) return;
  let suggestion: string | undefined;
  const rows = result.filter(row => row.provider === "slskd" && row.source?.kind === "soulseek")
    .map(({ aiSuggestion, ...row }) => {
      if (aiSuggestion === true) suggestion = row.id;
      return row;
    });
  show(rows, suggestion);
}
