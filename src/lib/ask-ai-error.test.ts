import { expect, it } from "vitest";
import { askAiErrorMessage } from "./ask-ai-error";

it("shows a distinct message per backend failure category", () => {
  expect(askAiErrorMessage("[not_configured] AI context lookup needs an enabled OpenAI-compatible API in Connections")).toContain("add it in Settings → Connections");
  expect(askAiErrorMessage(new Error("[network] AI context service request timed out"))).toBe("Couldn't reach the AI service — try again.");
  expect(askAiErrorMessage("[unusable_answer] AI context service returned invalid JSON")).toBe("The AI answer couldn't be used — try again.");
  expect(askAiErrorMessage("[no_sources] No source-backed context was found for this item")).toBe("No reliable source information was found for this item.");
  expect(askAiErrorMessage("No source-backed context was found for this item")).toBe("No reliable source information was found for this item.");
  expect(askAiErrorMessage("Invalid or oversized title")).toContain("Could not look up context");
});
