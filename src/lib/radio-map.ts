export interface StationLocation {
  countryCode?: string;
  region?: string;
  latitude?: number;
  longitude?: number;
}

export interface MapPoint { x: number; y: number }
export interface MapView { x: number; y: number; zoom: number }
export type MapProjection = "map" | "globe";
export const worldView: MapView = { x: 0.5, y: 0.5, zoom: 1 };
export const maxMapZoom = 16;
export const mapPinSize = 44;

export function stationPoint(location: StationLocation | null | undefined): MapPoint | null {
  const latitude = location?.latitude, longitude = location?.longitude;
  if (typeof latitude !== "number" || typeof longitude !== "number" ||
      !Number.isFinite(latitude) || !Number.isFinite(longitude) ||
      latitude < -90 || latitude > 90 || longitude < -180 || longitude > 180) return null;
  return { x: (longitude + 180) / 360, y: (90 - latitude) / 180 };
}

export function limitMapView(view: MapView, projection: MapProjection = "map"): MapView {
  const zoom = Math.min(maxMapZoom, Math.max(1, view.zoom));
  if (projection === "globe") {
    return { x: ((view.x % 1) + 1) % 1, y: Math.min(1, Math.max(0, view.y)), zoom };
  }
  const margin = 0.5 / zoom;
  return { x: Math.max(margin, Math.min(1 - margin, view.x)), y: Math.max(margin, Math.min(1 - margin, view.y)), zoom };
}

export function mapPosition(point: MapPoint, view: MapView): MapPoint {
  return { x: (point.x - view.x) * view.zoom + 0.5, y: (point.y - view.y) * view.zoom + 0.5 };
}

const longitude = (x: number) => (x - 0.5) * Math.PI * 2;
const latitude = (y: number) => (0.5 - y) * Math.PI;

/** Orthographic globe coordinates, using the viewport height as the diameter at unit zoom. */
export function globePosition(point: MapPoint, view: MapView, aspect = 2): MapPoint | null {
  const phi = latitude(point.y), center = latitude(view.y);
  const delta = longitude(point.x) - longitude(view.x);
  const sinPhi = Math.sin(phi), cosPhi = Math.cos(phi);
  const sinCenter = Math.sin(center), cosCenter = Math.cos(center);
  const cosDelta = Math.cos(delta);
  if (sinCenter * sinPhi + cosCenter * cosPhi * cosDelta < 0) return null;
  return {
    x: 0.5 + cosPhi * Math.sin(delta) * view.zoom / (2 * aspect),
    y: 0.5 - (cosCenter * sinPhi - sinCenter * cosPhi * cosDelta) * view.zoom / 2,
  };
}

/** Inverse orthographic projection. The centre is fixed for an entire
 * frame. The rasterizer passes the same output point for every pixel. */
export function globeTextureProjector(center: MapPoint) {
  const sinCenter = Math.sin(latitude(center.y)), cosCenter = Math.cos(latitude(center.y));
  return (x: number, y: number, output: MapPoint): boolean => {
    const square = x * x + y * y;
    if (square > 1) return false;
    const z = Math.sqrt(1 - square);
    const phi = Math.asin(Math.min(1, Math.max(-1, z * sinCenter + y * cosCenter)));
    const u = center.x + Math.atan2(x, z * cosCenter - y * sinCenter) / (2 * Math.PI);
    output.x = u - Math.floor(u);
    output.y = 0.5 - phi / Math.PI;
    return true;
  };
}

/** Move the point under the gesture's starting position to its new position. */
export function zoomMapAt(
  view: MapView, nextZoom: number, from: MapPoint, to: MapPoint, projection: MapProjection, aspect: number,
): MapView {
  const zoom = Math.min(maxMapZoom, Math.max(1, nextZoom));
  if (zoom === view.zoom && from.x === to.x && from.y === to.y) return view;
  if (projection === "map") {
    return limitMapView({
      x: view.x + (from.x - 0.5) / view.zoom - (to.x - 0.5) / zoom,
      y: view.y + (from.y - 0.5) / view.zoom - (to.y - 0.5) / zoom,
      zoom,
    });
  }

  // A tap outside the sphere anchors to the nearest point on its limb.
  function globeOffset(point: MapPoint, scale: number) {
    const x = (point.x - 0.5) * 2 * aspect / scale;
    const y = (0.5 - point.y) * 2 / scale;
    const radius = Math.hypot(x, y);
    const factor = radius > 1 - 1e-12 ? (1 - 1e-12) / radius : 1;
    return { x: x * factor, y: y * factor };
  }
  const start = globeOffset(from, view.zoom);
  const point = { x: view.x, y: view.y };
  globeTextureProjector(view)(start.x, start.y, point);
  const target = globeOffset(to, zoom);
  const phi = latitude(point.y);
  const cosPhi = Math.cos(phi);
  const clampUnit = (value: number) => Math.min(1, Math.max(-1, value));
  // East = cos(phi) sin(delta), so there can be two camera longitudes.
  // For each, solve the north offset with the point on the visible hemisphere.
  const east = Math.asin(clampUnit(target.x / cosPhi));
  let nearest: MapView = { ...view, zoom };
  let bestError = Infinity, bestTurn = Infinity;
  for (const delta of [east, Math.PI - east]) {
    const north = Math.sin(phi), depth = cosPhi * Math.cos(delta);
    const radius = Math.hypot(north, depth);
    const center = Math.atan2(north, depth) - Math.asin(radius ? clampUnit(target.y / radius) : 0);
    const centerLatitude = ((center + 3 * Math.PI) % (2 * Math.PI)) - Math.PI;
    const candidate = limitMapView({ x: point.x - delta / (2 * Math.PI), y: 0.5 - centerLatitude / Math.PI, zoom }, projection);
    const projected = globePosition(point, candidate, aspect);
    if (!projected) continue;
    const error = Math.hypot(projected.x - (0.5 + target.x * zoom / (2 * aspect)),
      projected.y - (0.5 - target.y * zoom / 2));
    const turn = Math.hypot(((candidate.x - view.x + 1.5) % 1) - 0.5, candidate.y - view.y);
    if (error < bestError - 1e-9 || (Math.abs(error - bestError) <= 1e-9 && turn < bestTurn)) {
      nearest = candidate;
      bestError = error;
      bestTurn = turn;
    }
  }
  return nearest;
}

export function fitRadioMap(positions: readonly MapPoint[], projection: MapProjection): MapView {
  if (!positions.length) return worldView;
  const first = positions[0]!.x;
  // A flat map ends at the date line. Only the globe can turn across it.
  const xs = positions.map(({ x }) => projection === "map" ? x : first + ((x - first + 1.5) % 1) - 0.5);
  const ys = positions.map(({ y }) => y);
  const minX = Math.min(...xs), maxX = Math.max(...xs), minY = Math.min(...ys), maxY = Math.max(...ys);
  const spread = Math.max(maxX - minX, maxY - minY, 0.08);
  if (spread > 0.5) return projection === "map" ? worldView : { ...positions[0]!, zoom: 1 };
  const x = ((minX + maxX) / 2 + 1) % 1, y = (minY + maxY) / 2;
  if (projection === "map") return limitMapView({ x, y, zoom: Math.min(4, 0.7 / spread) });
  // Latitude and longitude do not scale linearly on the globe. Fit what
  // actually gets projected, leaving room for the edges of the buttons.
  const center = { x, y, zoom: 1 };
  let zoom = 4;
  for (const point of positions) {
    const projected = globePosition(point, center, 1);
    if (!projected) return { ...positions[0]!, zoom: 1 };
    const extent = Math.max(Math.abs(projected.x - 0.5), Math.abs(projected.y - 0.5));
    if (extent > 0) zoom = Math.min(zoom, 0.36 / extent);
  }
  return limitMapView({ x, y, zoom }, projection);
}

export interface MapCluster<T> extends MapPoint { id: string; stations: T[] }

export function clusterStations<T extends { id: string; location?: StationLocation | null }>(
  stations: readonly T[], view: MapView, width: number, projection: MapProjection = "map", height = width / 2,
): MapCluster<T>[] {
  // Keep the first station as each fixed anchor. Moving the center as a
  // group grows can leave two previously separate touch targets overlapping.
  const groups: MapCluster<T>[] = [];
  const viewport = Number.isFinite(width) && width > 0 ? width : 360;
  const viewportHeight = Number.isFinite(height) && height > 0 ? height : viewport / 2;
  const clamp = (fraction: number, size: number) => Math.max(mapPinSize / 2, Math.min(size - mapPinSize / 2, fraction * size));
  for (const station of stations) {
    const point = stationPoint(station.location);
    if (!point) continue;
    const projected = projection === "globe" ? globePosition(point, view, viewport / viewportHeight) : mapPosition(point, view);
    if (!projected) continue;
    const { x, y } = projected;
    if (x < 0 || x > 1 || y < 0 || y > 1) continue;
    // Compare the same edge-clamped rectangles used by the viewport.
    // The station directory returns a small bounded page (normally 20).
    const left = clamp(x, viewport), top = clamp(y, viewportHeight);
    let nearest: MapCluster<T> | undefined;
    let distance = Infinity;
    for (const group of groups) {
      const dx = left - clamp(group.x, viewport), dy = top - clamp(group.y, viewportHeight);
      if (Math.abs(dx) >= mapPinSize + 2 || Math.abs(dy) >= mapPinSize + 2) continue;
      const squared = dx * dx + dy * dy;
      if (squared < distance) {
        nearest = group;
        distance = squared;
      }
    }
    if (nearest) nearest.stations.push(station);
    else groups.push({ id: station.id, x, y, stations: [station] });
  }
  return groups;
}

/** The view that pulls a tapped group apart: the group's middle, zoomed in until it splits.
 * Null when its members are in the same place, so that only a list can show them. */
export function zoomToGroup<T extends { id: string; location?: StationLocation | null }>(
  members: readonly T[], view: MapView, width: number, projection: MapProjection = "map", height = width / 2,
): MapView | null {
  const points = members.flatMap(member => stationPoint(member.location) ?? []);
  if (points.length < 2) return null;
  const first = points[0]!.x;
  const xs = points.map(({ x }) => projection === "map" ? x : first + ((x - first + 1.5) % 1) - 0.5);
  const ys = points.map(({ y }) => y);
  const x = ((Math.min(...xs) + Math.max(...xs)) / 2 + 1) % 1, y = (Math.min(...ys) + Math.max(...ys)) / 2;
  for (let zoom = view.zoom; zoom < maxMapZoom;) {
    zoom = Math.min(maxMapZoom, zoom * 2);
    const next = limitMapView({ x, y, zoom }, projection);
    const groups = clusterStations(members, next, width, projection, height);
    if (groups.length > 1 || (groups[0]?.stations.length ?? 0) < points.length) return next;
  }
  return null;
}

export interface MapLabel extends MapPoint { name: string; city: boolean }
type LabelData = { countries: (string | number)[][]; cities: (string | number)[][] };

/** Country names from 2×, large cities from 4×, more of each further in. Names never overlap
 * each other or a pin, and the largest places come first. */
export function mapLabels(
  data: LabelData, view: MapView, projection: MapProjection, width: number, height: number,
  pins: readonly MapPoint[] = [],
  /** Pixel boxes under the buttons drawn on the map: centre, half width and height. */
  covered: readonly { x: number; y: number; half: number; tall: number }[] = [],
): MapLabel[] {
  if (view.zoom < 2 || width <= 0 || height <= 0) return [];
  const rank = view.zoom >= 8 ? 9 : view.zoom >= 4 ? 5 : 3;
  const candidates = [
    ...data.countries.filter(row => (row[3] as number) <= rank).map(row => ({ row, city: false })),
    ...(view.zoom >= 4 ? data.cities.map(row => ({ row, city: true })) : []),
  ];
  const taken = [...covered, ...pins.map(pin => ({ x: pin.x * width, y: pin.y * height, half: 12, tall: 24 }))];
  const labels: MapLabel[] = [];
  for (const { row, city } of candidates) {
    const point = { x: (row[1] as number) / 3600, y: (row[2] as number) / 1800 };
    const at = projection === "globe" ? globePosition(point, view, width / height) : mapPosition(point, view);
    if (!at) continue;
    const name = row[0] as string, half = name.length * 3.2 + 3;
    const x = at.x * width, y = at.y * height;
    if (x < half || x > width - half || y < 8 || y > height - 8) continue;
    if (taken.some(box => Math.abs(box.x - x) < box.half + half && Math.abs(box.y - y) < (box.tall + 14) / 2)) continue;
    taken.push({ x, y, half, tall: 14 });
    labels.push({ name, city, x: at.x, y: at.y });
    if (labels.length === 40) break;
  }
  return labels;
}
