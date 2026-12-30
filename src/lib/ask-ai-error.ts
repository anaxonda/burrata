/** Map a backend `[category] message` failure from `lookup_media_context` to a user message. */
export function askAiErrorMessage(failure: unknown): string {
  const text = failure instanceof Error ? failure.message : String(failure);
  const category = /\[(busy|credit|settings_unavailable|access_denied|request_rejected|throttled|invalid_request|not_configured|network|unusable_answer|no_sources)\]/.exec(text)?.[1];
  if (category === "credit") return "Your AI key is out of credit or has reached its limit.";
  if (category === "busy") return "An AI lookup is in progress. Wait for it to finish, then try again.";
  if (category === "settings_unavailable") return "Couldn't read AI settings. Check Settings → Connections and try again.";
  if (category === "access_denied") return "The AI service denied access. Check your API key and model in Settings → Connections.";
  if (category === "request_rejected") return "The AI service rejected the request. Check the endpoint and model in Settings → Connections.";
  if (category === "throttled") return "The AI service has reached a request limit. Try again later.";
  if (category === "invalid_request") return "Check this item's title and metadata before trying again.";
  if (category === "not_configured") return "AI connection isn't set up — add it in Settings → Connections.";
  if (category === "network") return "Couldn't reach the AI service — try again.";
  if (category === "unusable_answer") return "The AI answer couldn't be used — try again.";
  if (category === "no_sources" || text.includes("source-backed")) return "No reliable source information was found for this item.";
  return "Could not look up context. Check the configured AI connection and try again.";
}
