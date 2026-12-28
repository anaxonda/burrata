// Suggested where a comparison was made: for song matching these found more songs than small models.
export const aiTasks = [
  { key: "lyricsTranslation", label: "Lyrics translation", suggestions: [] },
  { key: "wordExplanations", label: "Word explanations", suggestions: [] },
  { key: "songMatching", label: "Song matching", suggestions: ["openai/gpt-6.2-sol", "anthropic/claude-sonnet-5.6", "openai/gpt-6-luna"] },
  { key: "information", label: "Artist and song information", suggestions: [] },
] as const;
export type TaskModels = Partial<Record<typeof aiTasks[number]["key"], string>>;

export function translationModel(settings: { taskModels?: TaskModels; model?: string }): string {
  return settings.taskModels?.lyricsTranslation?.trim() || settings.model?.trim() || "";
}
