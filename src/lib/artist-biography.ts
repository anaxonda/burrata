import { artistCatalogUrl, linkedCatalogArtist } from "./artist-catalog";
import type { ArtistRef } from "./artist-types";

/** In-app destination for a link; `url` stays as the browser fallback. */
/** A Discogs release or master the biography mentions; opens the in-app release page. */
export type BiographyRelease = { kind: "release" | "master"; id: string };
export type BiographySegment = { text: string; url?: string; artist?: ArtistRef; artistName?: string; release?: BiographyRelease; /** The linked artist's name when `text` is only part of it. */ name?: string; /** The text is a placeholder, not the real name. */ unnamed?: true };
type Target = { artist?: ArtistRef; artistName?: string; release?: BiographyRelease; unnamed?: true };

/** Where a biography link goes given the handlers the host view provides. */
export type BiographyLinkAction =
  | { kind: "artist"; artist: ArtistRef }
  | { kind: "artistName"; name: string }
  | { kind: "release"; release: BiographyRelease }
  | { kind: "url"; url: string };

export function biographyLinkAction(segment: BiographySegment, handlers: { artist?: boolean; artistName?: boolean; release?: boolean }): BiographyLinkAction | null {
  if (segment.release && handlers.release) return { kind: "release", release: segment.release };
  if (segment.artist && handlers.artist) return { kind: "artist", artist: segment.artist };
  if (segment.artistName && handlers.artistName) return { kind: "artistName", name: segment.artistName };
  return segment.url ? { kind: "url", url: segment.url } : null;
}

/** Last.fm artist pages (/music/<Artist>, nothing deeper) become name lookups. */
export function lastFmArtistName(url: string): string | undefined {
  try {
    const parsed = new URL(url);
    if (!/^(?:www\.)?last\.fm$/i.test(parsed.hostname)) return undefined;
    const match = parsed.pathname.match(/^\/music\/([^/]+)\/?$/);
    if (!match || match[1].startsWith("+")) return undefined;
    const name = decodeURIComponent(match[1].replace(/\+/g, " ")).trim();
    return name || undefined;
  } catch { return undefined; }
}
/** Resolved Discogs ID references keyed like "a104680" (kind letter + id). */
export type BiographyEntities = Record<string, string>;

/** Discogs disambiguates same-name artists with a numeric suffix, e.g. "Herb Alpert (2)". */
export function cleanDiscogsName(name: string): string {
  return name.replace(/\s+\(\d+\)\s*$/, "").trim();
}

function safeUrl(value: string): string | undefined {
  try {
    const url = new URL(value.trim());
    return url.protocol === "https:" && url.hostname && !url.username && !url.password ? url.href : undefined;
  } catch { return undefined; }
}

function push(result: BiographySegment[], text: string, url?: string, target?: Target) {
  if (!text) return;
  const last = result[result.length - 1];
  const hasTarget = (value?: Target) => Boolean(value?.artist || value?.artistName || value?.release);
  if (last && last.url === url && !hasTarget(last) && !hasTarget(target)) last.text += text;
  else result.push({text, ...(url ? {url} : {}), ...(target?.artist ? {artist: target.artist} : {}), ...(target?.artistName ? {artistName: target.artistName} : {}), ...(target?.release ? {release: target.release} : {}), ...(target?.unnamed ? {unnamed: true as const} : {})});
}

/** In-app target for an anchor in an HTML biography, when the link is a known artist page. */
function anchorTarget(url: string | undefined): Target | undefined {
  if (!url) return undefined;
  const name = lastFmArtistName(url);
  if (name) return {artistName: name};
  const artist = linkedCatalogArtist({url} as Parameters<typeof linkedCatalogArtist>[0]);
  return artist && (artist.provider === "monochrome" || artist.provider === "discogs") ? {artist} : undefined;
}

/** A musical artist the Wikipedia article links, and the words it links. */
export type BiographyArtistLink = { text: string; name: string; artist: ArtistRef };

/**
 * Link the first whole-word mention of each artist. Longer names go first, so a
 * surname never splits another artist's full name.
 */
function linkedSegments(text: string, links: readonly { text: string; key: string; segment: Omit<BiographySegment, "text"> }[], keepWhole = false): BiographySegment[] {
  const found: { start: number; end: number; link: Pick<(typeof links)[number], "text" | "segment"> }[] = [];
  const linked = new Set<string>();
  const wordCharacter = /[\p{L}\p{M}\p{N}]/u;
  for (const link of [...links].sort((a, b) => b.text.length - a.text.length)) {
    if (!link.text || linked.has(link.key)) continue;
    for (let start = text.indexOf(link.text); start >= 0; start = text.indexOf(link.text, start + 1)) {
      const end = start + link.text.length;
      if (wordCharacter.test(Array.from(text.slice(Math.max(0, start - 2), start)).pop() ?? "")
        || wordCharacter.test(Array.from(text.slice(end, end + 2))[0] ?? "")
        || found.some(other => start < other.end && end > other.start)) continue;
      // `keepWhole`: later mentions stay plain, but no shorter name may link a part of them.
      found.push({ start, end, link: linked.has(link.key) ? { text: link.text, segment: {} } : link });
      linked.add(link.key);
      if (!keepWhole) break;
    }
  }
  const result: BiographySegment[] = [];
  let position = 0;
  for (const { start, end, link } of found.sort((a, b) => a.start - b.start)) {
    push(result, text.slice(position, start));
    result.push({ text: link.text, ...link.segment });
    position = end;
  }
  push(result, text.slice(position));
  return result;
}

function wikipediaSegments(text: string, links: readonly BiographyArtistLink[]): BiographySegment[] {
  return linkedSegments(text, links.map(link => ({ text: link.text, key: `${link.artist.provider}:${link.artist.id}`,
    segment: { url: artistCatalogUrl(link.artist), artist: link.artist, name: link.name } })));
}

const MAX_AI_LINKS = 8;

/**
 * A text the AI wrote, with the artists it says it mentions as lookups by name. The names may be
 * wrong, so none is looked up before a click and none has a web address of its own.
 */
export function aiTextSegments(text: string, names: readonly string[], self: readonly (string | null | undefined)[]): BiographySegment[] {
  const key = (name: string) => name.normalize("NFKC").trim().replace(/\s+/g, " ").toLocaleLowerCase();
  const own = new Set(self.map(name => key(name ?? "")));
  const wanted = names.map(name => name.trim()).filter(name => name && !own.has(key(name)));
  // The artist's own names take their place in the text, so that no shorter name links a part of them.
  const reserved = self.flatMap(name => name?.trim() ? [name.trim()] : []);
  const links = [...wanted.map(name => ({ text: name, key: key(name), segment: { artistName: name } })),
    ...reserved.map(name => ({ text: name, key: `own:${key(name)}`, segment: {} }))];
  let left = MAX_AI_LINKS;
  return linkedSegments(text, links, true).reduce<BiographySegment[]>((all, segment) => {
    push(all, segment.text, undefined, segment.artistName && left-- > 0 ? { artistName: segment.artistName } : undefined);
    return all;
  }, []);
}

/** The credit YouTube Music ends its Wikipedia copies with. It often shortens both addresses ("Jo_Staf..."), which leads nowhere. */
const WIKIPEDIA_CREDIT = /\s*From Wikipedia \((https?:\/\/\S+)\) under (?:the )?Creative Commons Attribution(?:[ -]ShareAlike)?(?: License)?,? CC[ -]BY[ -]SA (\d\.\d) \(https?:\/\/\S+\)\.?\s*$/i;

/** The same credit in short, with working links only. */
function wikipediaCredit(article: string, version: string): BiographySegment[] {
  const url = /\.\.\.$|…$/.test(article) ? undefined : safeUrl(article.replace(/^http:/i, "https:"));
  return [
    { text: "\n\nFrom " }, { text: "Wikipedia", ...(url && /^https:\/\/[a-z-]+\.wikipedia\.org\/wiki\//.test(url) ? { url } : {}) },
    { text: ", " }, { text: `CC BY-SA ${version}`, url: `https://creativecommons.org/licenses/by-sa/${version}/` },
  ];
}

/** Render provider text as text and explicitly validated links, never HTML. */
export function biographySegments(text: string, source?: string | null, entities?: BiographyEntities | null, links?: readonly BiographyArtistLink[] | null): BiographySegment[] {
  const normalized = text.replace(/\r\n?|\u240d\n?/g, "\n");
  const credit = normalized.match(WIKIPEDIA_CREDIT);
  if (credit?.index) {
    const body = biographySegments(normalized.slice(0, credit.index), source, entities, links);
    return [...body, ...wikipediaCredit(credit[1]!, credit[2]!)];
  }
  const provider = source?.trim().toLowerCase();
  if (provider === "wikipedia" && links?.length) return wikipediaSegments(normalized, links);
  if (provider === "discogs") return discogsSegments(normalized, entities ?? undefined);
  if ((provider === "monochrome" || provider === "last.fm") && /<\/?(?:p|br|a|b|strong|i|em|div|span|ul|ol|li|h[1-6]|script|style)\b|&(?:amp|lt|gt|quot|apos|nbsp|#\d+|#x[\da-f]+);/i.test(normalized) && typeof document !== "undefined") return htmlSegments(normalized);
  return normalized ? [{text:normalized}] : [];
}

function discogsSegments(text: string, resolved?: BiographyEntities): BiographySegment[] {
  const result: BiographySegment[] = [];
  const tokens = /\[url(?:=([^\]\r\n]+))?\]([\s\S]*?)\[\/url\]|\[([arml]|[rm]=)(\d+)\]|\[([arml])=([^\]\r\n]+)\]|\[\/?(?:b|i|u|s|quote)\]/gi;
  const entities: Record<string, [string, string]> = {a:["artist","Artist on Discogs"],r:["release","release"],m:["master","release"],l:["label","Label on Discogs"]};
  let position = 0;
  for (const match of text.matchAll(tokens)) {
    push(result, text.slice(position, match.index));
    if (match[2] !== undefined) {
      // Nested formatting is rendered as text inside a single safe link.
      const label = discogsSegments(match[2], resolved).map(segment => segment.text).join("");
      push(result, label, safeUrl(match[1] ?? label));
    } else if (match[3]) {
      const kind = match[3][0].toLowerCase(), [path, fallback] = entities[kind];
      const known = resolved?.[`${kind}${match[4]}`];
      const name = typeof known === "string" ? cleanDiscogsName(known) : "";
      push(result, name || fallback, `https://www.discogs.com/${path}/${match[4]}`, kind === "a" ? {artist: {provider: "discogs", id: match[4]}, ...(name ? {} : {unnamed: true as const})}
        : kind === "r" || kind === "m" ? {release: {kind: kind === "m" ? "master" : "release", id: match[4]}, ...(name ? {} : {unnamed: true as const})} : undefined);
    } else if (match[5]) {
      const name = match[6].trim(), kind = entities[match[5].toLowerCase()][0];
      if (name) {
        const search = new URL("https://www.discogs.com/search/");
        search.searchParams.set("q", name); search.searchParams.set("type", kind);
        const artistName = match[5].toLowerCase() === "a" ? cleanDiscogsName(name) : "";
        push(result, match[6], search.href, artistName ? {artistName} : undefined);
      } else push(result, match[0]);
    }
    position = match.index + match[0].length;
  }
  push(result, text.slice(position));
  return result;
}

function htmlSegments(text: string): BiographySegment[] {
  const template = document.createElement("template"), result: BiographySegment[] = [];
  template.innerHTML = text;
  const newline = () => { if (result.length && !result[result.length - 1]!.text.endsWith("\n")) push(result, "\n"); };
  const walk = (node: Node, link?: string) => {
    if (node.nodeType === 3) { push(result, node.textContent ?? "", link, anchorTarget(link)); return; }
    if (node.nodeType !== 1) return;
    const element = node as Element, tag = element.tagName.toLowerCase();
    if (["script", "style", "iframe", "object", "template"].includes(tag)) return;
    if (tag === "br") { push(result, "\n"); return; }
    const block = ["p", "div", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6"].includes(tag);
    if (block) newline();
    const href = tag === "a" ? safeUrl(element.getAttribute("href") ?? "") : link;
    for (const child of element.childNodes) walk(child, href);
    if (block) { newline(); if (tag === "p") push(result, "\n"); }
  };
  for (const child of template.content.childNodes) walk(child);
  while (result.length && /^\n+$/.test(result[result.length - 1]!.text)) result.pop();
  if (result.length) result[result.length - 1].text = result[result.length - 1]!.text.replace(/\n+$/, "");
  return result;
}
