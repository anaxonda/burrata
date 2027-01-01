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
export const maxMapZoom = 8;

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

/** Orthographic globe coordinates in the same 2:1 viewport as the map. */
export function globePosition(point: MapPoint, view: MapView): MapPoint | null {
  const phi = latitude(point.y), center = latitude(view.y);
  const delta = longitude(point.x) - longitude(view.x);
  const sinPhi = Math.sin(phi), cosPhi = Math.cos(phi);
  const sinCenter = Math.sin(center), cosCenter = Math.cos(center);
  const cosDelta = Math.cos(delta);
  if (sinCenter * sinPhi + cosCenter * cosPhi * cosDelta < 0) return null;
  return {
    x: 0.5 + cosPhi * Math.sin(delta) * view.zoom / 4,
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

export function fitRadioMap(positions: readonly MapPoint[], projection: MapProjection): MapView {
  if (!positions.length) return worldView;
  const first = positions[0]!.x;
  const xs = positions.map(({ x }) => first + ((x - first + 1.5) % 1) - 0.5);
  const ys = positions.map(({ y }) => y);
  const minX = Math.min(...xs), maxX = Math.max(...xs), minY = Math.min(...ys), maxY = Math.max(...ys);
  const spread = Math.max(maxX - minX, maxY - minY, 0.08);
  if (spread > 0.5) return worldView;
  const x = ((minX + maxX) / 2 + 1) % 1, y = (minY + maxY) / 2;
  return limitMapView({ x, y, zoom: Math.min(4, 0.7 / spread) }, projection);
}

export interface MapCluster<T> extends MapPoint { id: string; stations: T[] }

export function clusterStations<T extends { id: string; location?: StationLocation | null }>(
  stations: readonly T[], view: MapView, width: number, projection: MapProjection = "map",
): MapCluster<T>[] {
  const bins = new Map<string, MapCluster<T>>();
  const columns = Math.max(5, Math.round(width / 40));
  const rows = Math.max(3, Math.round(columns / 2));
  for (const station of stations) {
    const point = stationPoint(station.location);
    if (!point) continue;
    const projected = projection === "globe" ? globePosition(point, view) : mapPosition(point, view);
    if (!projected) continue;
    const { x, y } = projected;
    if (x < 0 || x > 1 || y < 0 || y > 1) continue;
    const id = `${Math.min(columns - 1, Math.floor(x * columns))}:${Math.min(rows - 1, Math.floor(y * rows))}`;
    const group = bins.get(id);
    if (!group) bins.set(id, { id, x, y, stations: [station] });
    else {
      const size = group.stations.length;
      group.x = (group.x * size + x) / (size + 1);
      group.y = (group.y * size + y) / (size + 1);
      group.stations.push(station);
    }
  }
  return [...bins.values()];
}
