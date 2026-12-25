// A one-line track subtitle reads "artist · album · source · length". In a narrow row, cutting every part to an ellipsis
// says nothing: the album goes first, then the source, so the artist and the length stay readable.
const MIN_READABLE = 72; // px: less than this of a cut part is only a few letters and an ellipsis.
const cut = (part: Element | null) => Boolean(part && part.scrollWidth > part.clientWidth);
const crumb = (part: Element | null) => cut(part) && part!.clientWidth < MIN_READABLE;

function measure(line: HTMLElement) {
  delete line.dataset.drop;
  const artist = line.querySelector(":scope > .row-artist");
  const album = line.querySelector(":scope > .album");
  const source = line.querySelector(":scope > .row-meta");
  const albumText = album?.querySelector(".album-link") ?? album;
  if (!(cut(artist) || crumb(albumText) || crumb(source))) return;
  if (album) {
    line.dataset.drop = "album";
    if (!(cut(artist) || crumb(source))) return;
  }
  if (source) line.dataset.drop = album ? "album source" : "source";
}

export function fitSubtitle(line: HTMLElement) {
  if (typeof ResizeObserver === "undefined") return;
  // Dropping parts never changes the line's own width, so this cannot loop.
  const size = new ResizeObserver(() => measure(line));
  size.observe(line);
  const text = new MutationObserver(() => measure(line));
  text.observe(line, { childList: true, characterData: true, subtree: true });
  return { destroy() { size.disconnect(); text.disconnect(); } };
}
