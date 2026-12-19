/** A title that is empty or only a long hex identifier (a media server item id) is not a title people can read. */
export const UNKNOWN_TITLE = "Unknown title";
export function readableTitle(title: string | null | undefined): string {
  const text = (title ?? "").trim();
  return !text || /^[0-9a-f]{20,}$/i.test(text) ? UNKNOWN_TITLE : text;
}
