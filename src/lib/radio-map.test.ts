import { describe, expect, it } from "vitest";
import { clusterStations, fitRadioMap, globePosition, globeTextureProjector, limitMapView, mapLabels, mapPosition, stationPoint, worldView, zoomMapAt, zoomToGroup } from "./radio-map";

describe("radio station map", () => {
  it("maps a reported coordinate pair and ignores absent or invalid coordinates", () => {
    expect(stationPoint({ latitude: 0, longitude: 0 })).toEqual({ x: 0.5, y: 0.5 });
    expect(stationPoint({ latitude: 90, longitude: -180 })).toEqual({ x: 0, y: 0 });
    for (const location of [null, {}, { latitude: 2 }, { latitude: Infinity, longitude: 0 },
      { latitude: -91, longitude: -72 }, { latitude: 46, longitude: 181 }]) {
      expect(stationPoint(location)).toBeNull();
    }
  });

  it("clusters nearby stations and drops unmapped or offscreen stations when zooming", () => {
    const stations = [
      { id: "a", location: { latitude: 40, longitude: -72 } },
      { id: "b", location: { latitude: 41, longitude: -73 } },
      { id: "c", location: { latitude: 50, longitude: 153 } },
      { id: "d", location: { region: "Québec" } },
    ];
    const cluster = (view = worldView) => clusterStations(stations, view, 420).map(group => group.stations.map(station => station.id));
    expect(cluster()).toEqual([["a", "b"], ["c"]]);
    expect(cluster(limitMapView({ x: 0.3, y: 0.28, zoom: 4 })).flat()).toEqual(["a", "b"]);
    expect(limitMapView({ x: -1, y: 2, zoom: 2 })).toEqual({ x: 0.25, y: 0.75, zoom: 2 });
  });

  it("keeps touch targets separate across old grid boundaries and clamped edges", () => {
    const stations = [-179, -123, -7, 7, 110, 177].map((longitude, index) =>
      ({ id: String(index), location: { latitude: index % 2 ? -1 : 1, longitude } }));
    const clusters = clusterStations(stations, worldView, 400);
    expect(clusters.map(group => group.stations.map(row => row.id))).toEqual([["0", "1"], ["2", "3"], ["4"], ["5"]]);
    expect(clusters[1]!.x).toBeCloseTo(stationPoint(stations[2]!.location)!.x);
    const zoomed = clusterStations(stations, { ...worldView, zoom: 4 }, 400);
    expect(zoomed.map(group => group.id)).toEqual(["2", "3"]);
  });

  it("keeps every visible station reachable exactly once on narrow and wide screens", () => {
    const stations = Array.from({ length: 50 }, (_, index) => ({
      id: String(index), location: { latitude: (index * 43 % 180) - 90, longitude: (index * 107 % 360) - 180 },
    }));
    for (const projection of ["map", "globe"] as const) {
      const visible = stations.filter(row => projection === "map" || globePosition(stationPoint(row.location)!, worldView));
      for (const width of [237, 320, 390, 769, 1365]) {
        const height = projection === "globe" ? width : width / 2;
        const pins = clusterStations(stations, worldView, width, projection, height);
        expect(pins.flatMap(pin => pin.stations.map(row => row.id)).sort()).toEqual(visible.map(row => row.id).sort());
        const clamp = (value: number, size: number) => Math.max(22, Math.min(size - 22, size * value));
        for (const [index, pin] of pins.entries()) {
          const left = clamp(pin.x, width), top = clamp(pin.y, height);
          expect(pins.slice(index + 1).some(other =>
            Math.abs(left - clamp(other.x, width)) < 44 && Math.abs(top - clamp(other.y, height)) < 44)).toBe(false);
        }
      }
    }
  });

  it("keeps the hidden hemisphere out of globe clusters and wraps after a turn", () => {
    const front = { id: "near", location: { latitude: 0, longitude: 0 } };
    const back = { id: "far", location: { latitude: 0, longitude: 170 } };
    expect(globePosition(stationPoint(front.location)!, worldView)).toEqual({ x: 0.5, y: 0.5 });
    expect(globePosition(stationPoint(back.location)!, worldView)).toBeNull();
    const point = { x: 0, y: 0 };
    const project = globeTextureProjector(worldView);
    expect(project(0, 0, point)).toBe(true);
    expect(point).toEqual({ x: 0.5, y: 0.5 });
    expect(project(1, 1, point)).toBe(false);
    const turned = limitMapView({ x: 1.97, y: 0.5, zoom: 1 }, "globe");
    expect(clusterStations([front, back], turned, 400, "globe").flatMap(cluster => cluster.stations)).toEqual([back]);
  });

  it("keeps station markers on their land coordinates when moving across the date line and poles", () => {
    const point = { x: 0, y: 0 };
    for (const view of [worldView, { x: .99, y: .18, zoom: 2 }, { x: .01, y: .9, zoom: 4 }]) {
      const project = globeTextureProjector(view);
      for (const latitude of [-85, -57, 9, 38, 86]) {
        for (const longitude of [-179, -34, 10, 78, 179]) {
          const original = stationPoint({ latitude, longitude })!;
          for (const aspect of [1, 2]) {
            const pin = globePosition(original, view, aspect);
            if (!pin) continue;
            expect(project((pin.x - .5) * 2 * aspect / view.zoom, (.5 - pin.y) * 2 / view.zoom, point)).toBe(true);
            expect(point.x).toBeCloseTo(original.x, 8);
            expect(point.y).toBeCloseTo(original.y, 8);
          }
        }
      }
    }
  });

  it("frames nearby results together, including across the date line", () => {
    const location = (longitude: number) => stationPoint({ latitude: 52, longitude })!;
    const view = fitRadioMap([location(179), location(-179)], "globe");
    expect(view.x).toBeCloseTo(0);
    expect(view.zoom).toBeGreaterThan(1);
    expect(globePosition(location(179), view)).not.toBeNull();
    expect(globePosition(location(-179), view)).not.toBeNull();
    expect(fitRadioMap([location(179), location(-179)], "map")).toEqual(worldView);
    const nearby = [179, -179].map(n => ({ id: String(n), location: { latitude: 52, longitude: n } }));
    expect(clusterStations(nearby, view, 390, "globe")).toHaveLength(1);
  });

  it("fits the north and south ends of a tall region on a globe", () => {
    const points = [9, 50, 64].map(latitude => stationPoint({ latitude, longitude: -114 })!);
    const view = fitRadioMap(points, "globe");
    for (const point of points) {
      const projected = globePosition(point, view)!;
      expect(projected.y).toBeGreaterThanOrEqual(0);
      expect(projected.y).toBeLessThanOrEqual(1);
    }
  });

  it("keeps the flat-map coordinate under a moving pinch center", () => {
    const view = { x: 0.55, y: 0.4, zoom: 2 };
    const location = { x: 0.65, y: 0.28 };
    const center = { x: 0.55, y: 0.45 };
    const next = zoomMapAt(view, 3, mapPosition(location, view), center, "map", 2);
    expect(mapPosition(location, next)).toEqual({ x: expect.closeTo(center.x), y: expect.closeTo(center.y) });
    expect(zoomMapAt(view, 0, center, center, "map", 2)).toEqual(worldView);
    expect(zoomMapAt(view, 32, center, center, "map", 2).zoom).toBe(16);
  });

  it("anchors globe zoom off center at the date line and in both hemispheres", () => {
    for (const y of [0.22, 0.5, 0.78]) {
      const view = { x: 0.98, y, zoom: 2 };
      const location = { x: 0.02, y: y + 0.025 };
      const start = globePosition(location, view, 1)!;
      const end = { x: start.x - 0.03, y: start.y + 0.04 };
      for (const zoom of [1.5, 4]) {
        const next = zoomMapAt(view, zoom, start, end, "globe", 1);
        expect(next.zoom).toBe(zoom);
        expect(globePosition(location, next, 1)).toEqual({ x: expect.closeTo(end.x, 8), y: expect.closeTo(end.y, 8) });
      }
    }
  });

  it("keeps a globe zoom from an empty corner near the touched limb", () => {
    const corner = { x: 0, y: 0 };
    const next = zoomMapAt(worldView, 2, corner, corner, "globe", 1);
    expect(next.zoom).toBe(2);
    expect(next.x).toBeLessThan(0.5);
    expect(next.y).toBeLessThan(0.5);
    const location = { x: 0, y: 0 };
    globeTextureProjector(worldView)(-Math.SQRT1_2 + 1e-10, Math.SQRT1_2 - 1e-10, location);
    expect(globePosition(location, next, 1)).toEqual({ x: expect.closeTo(0, 3), y: expect.closeTo(0, 3) });
  });

});

describe("tapping a group", () => {
  const place = (id: string, latitude: number, longitude: number) => ({ id, location: { latitude, longitude } });

  it.each(["map", "globe"] as const)("zooms the %s until separate places split, and lists places that never do", projection => {
    const apart = [place("lisbon", 38.7, -9.1), place("madrid", 40.4, -3.7)];
    const width = 360, height = projection === "map" ? 180 : 360;
    expect(clusterStations(apart, worldView, width, projection, height)).toHaveLength(1);
    const closer = zoomToGroup(apart, worldView, width, projection, height)!;
    expect(closer.zoom).toBeGreaterThan(1);
    expect(clusterStations(apart, closer, width, projection, height)).toHaveLength(2);
    const together = [place("a", 38.7, -9.1), place("b", 38.7, -9.1)];
    expect(zoomToGroup(together, worldView, width, projection, height)).toBeNull();
  });

  it("names countries and then cities as the map zooms, clear of pins and each other", () => {
    const data = { countries: [["Portugal", 1719, 504, 3]], cities: [["Lisbon", 1709, 513]] };
    const view = (zoom: number) => ({ x: 0.476, y: 0.28, zoom });
    expect(mapLabels(data, view(1), "map", 360, 180)).toEqual([]);
    expect(mapLabels(data, view(2), "map", 360, 180).map(label => label.name)).toEqual(["Portugal"]);
    expect(mapLabels(data, view(16), "map", 360, 180).map(label => label.name)).toEqual(["Portugal", "Lisbon"]);
    const pin = mapLabels(data, view(2), "map", 360, 180)[0]!;
    expect(mapLabels(data, view(2), "map", 360, 180, [pin])).toEqual([]);
  });
});
