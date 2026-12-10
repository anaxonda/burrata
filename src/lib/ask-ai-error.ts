/** Map a backend `[category] message` failure from `lookup_media_context` to a user message. */
export function askAiErrorMessage(failure: unknown): string {
  const text = failure instanceof Error ? failure.message : String(failure);
  const category = /\[(not_configured|network|unusable_answer|no_sources)\]/.exec(text)?.[1];
  if (category === "not_configured") return "AI connection isn't set up — add it in Settings → Connections.";
  if (category === "network") return "Couldn't reach the AI service — try again.";
  if (category === "unusable_answer") return "The AI answer couldn't be used — try again.";
  if (category === "no_sources" || text.includes("source-backed")) return "No reliable source information was found for this item.";
  return "Could not look up context. Check the configured AI connection and try again.";
}
