import { beginPlaceLabel, PLACE_QUERY_LIMIT, type ArtistArea, type ArtistPlacesEntry } from "./artist-places";
import type { ArtistProfile, ArtistSearchResult } from "./artist-types";
import type { StationLocation } from "./radio-map";
import { territoryLabel } from "./territory-label";

interface PlaceLink {
  label: string;
  name: string;
  entry: ArtistPlacesEntry;
}

const unusablePlace = /^(?:n\/?a|unknown|none|other|various|internet|online|worldwide|world|international|xx|xw|xe|zz|eu)$/i;
const areaId = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function placeDraft(value?: string | null): string {
  const draft = value?.trim().replace(/\s+/g, " ") ?? "";
  if (draft.length < 2 || Array.from(draft).length > PLACE_QUERY_LIMIT || unusablePlace.test(draft)
    || !/\p{L}/u.test(draft) || /[:/\\\p{C}]/u.test(draft)) return "";
  return draft;
}

function exactPlace(area?: ArtistArea | null): ArtistArea | undefined {
  const name = placeDraft(area?.name);
  if (!area || !name || !areaId.test(area.mbid)) return;
  return { ...area, mbid: area.mbid.toLowerCase(), name };
}

export function artistPlaceLinks(artist?: ArtistSearchResult | null, profile?: ArtistProfile | null): PlaceLink[] {
  if (!artist || artist.artist.provider !== "musicbrainz") return [];
  const currentProfile = profile?.artist.artist.provider === "musicbrainz" && profile.artist.artist.id === artist.artist.id ? profile : null;
  const begin = exactPlace(currentProfile?.beginArea);
  const associated = exactPlace(currentProfile?.associatedArea);
  const links: PlaceLink[] = [];
  if (begin) links.push({ label: beginPlaceLabel(currentProfile?.artist.artistType ?? artist.artistType), name: begin.name, entry: { area: begin } });
  if (associated) links.push({ label: "Main association", name: associated.name, entry: { area: associated } });
  if (links.length) return links;
  const draft = placeDraft(artist.country);
  return draft ? [{ label: "Reported location", name: territoryLabel(draft), entry: { draft } }] : [];
}

export function stationPlaceLink(station?: {
  id: string; provider?: string | null; isCustom?: boolean; country?: string | null; location?: StationLocation | null;
} | null): PlaceLink | undefined {
  if (!station || station.provider !== "radio_browser" || !station.id.startsWith("rb:") || station.isCustom) return;
  const region = placeDraft(station.location?.region);
  const country = placeDraft(station.location?.countryCode) || placeDraft(station.country);
  const draft = region || country;
  if (draft) return { label: "Explore artists here", name: region || territoryLabel(country), entry: { draft } };
}
