export interface StationLocation {
  countryCode?: string;
  region?: string;
  latitude?: number;
  longitude?: number;
}

export interface MapPoint { x: number; y: number }
export interface MapView { x: number; y: number; zoom: number }
export const worldView: MapView = { x: 0.5, y: 0.5, zoom: 1 };
export const maxMapZoom = 8;

export function stationPoint(location: StationLocation | null | undefined): MapPoint | null {
  const latitude = location?.latitude, longitude = location?.longitude;
  if (typeof latitude !== "number" || typeof longitude !== "number" ||
      !Number.isFinite(latitude) || !Number.isFinite(longitude) ||
      latitude < -90 || latitude > 90 || longitude < -180 || longitude > 180) return null;
  return { x: (longitude + 180) / 360, y: (90 - latitude) / 180 };
}

export function limitMapView(view: MapView): MapView {
  const zoom = Math.min(maxMapZoom, Math.max(1, view.zoom));
  const margin = 0.5 / zoom;
  return { x: Math.max(margin, Math.min(1 - margin, view.x)), y: Math.max(margin, Math.min(1 - margin, view.y)), zoom };
}

export function mapPosition(point: MapPoint, view: MapView): MapPoint {
  return { x: (point.x - view.x) * view.zoom + 0.5, y: (point.y - view.y) * view.zoom + 0.5 };
}

export interface MapCluster<T> extends MapPoint { id: string; stations: T[] }

export function clusterStations<T extends { id: string; location?: StationLocation | null }>(
  stations: readonly T[], view: MapView, width: number,
): MapCluster<T>[] {
  const bins = new Map<string, MapCluster<T>>();
  const columns = Math.max(5, Math.round(width / 40));
  const rows = Math.max(3, Math.round(columns / 2));
  for (const station of stations) {
    const point = stationPoint(station.location);
    if (!point) continue;
    const { x, y } = mapPosition(point, view);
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
