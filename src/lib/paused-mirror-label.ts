/** What a paused playlist file is called. `key` is a playlist, `favorites`, `history`, or `section:<playlist>:<section>`. */
export function pausedMirrorLabel(key: string, collections: { id: string; name: string }[]): string {
  if (key === "history" || key.startsWith("history:")) return "Listening History";
  const [, owner] = key.startsWith("section:") ? key.split(":") : [];
  const id = owner ?? key;
  const name = id === "favorites" ? "Liked Songs" : collections.find((item) => item.id === id)?.name ?? "playlist";
  return owner ? `${name} (section)` : name;
}
