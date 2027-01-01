import { describe, expect, it } from "vitest";
import { clusterStations, fitRadioMap, globePosition, globeTexturePoint, limitMapView, stationPoint, worldView } from "./radio-map";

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

  it("keeps the hidden hemisphere out of globe clusters and wraps after a turn", () => {
    const front = { id: "near", location: { latitude: 0, longitude: 0 } };
    const back = { id: "far", location: { latitude: 0, longitude: 170 } };
    expect(globePosition(stationPoint(front.location)!, worldView)).toEqual({ x: 0.5, y: 0.5 });
    expect(globePosition(stationPoint(back.location)!, worldView)).toBeNull();
    expect(globeTexturePoint(0, 0, worldView)).toEqual({ x: 0.5, y: 0.5 });
    expect(globeTexturePoint(1, 1, worldView)).toBeNull();
    const turned = limitMapView({ x: 1.97, y: 0.5, zoom: 1 }, "globe");
    expect(clusterStations([front, back], turned, 400, "globe").flatMap(cluster => cluster.stations)).toEqual([back]);
  });

  it("frames nearby results together, including across the date line", () => {
    const location = (longitude: number) => stationPoint({ latitude: 52, longitude })!;
    const view = fitRadioMap([location(179), location(-179)], "globe");
    expect(view.x).toBeCloseTo(0);
    expect(view.zoom).toBeGreaterThan(1);
    expect(globePosition(location(179), view)).not.toBeNull();
    expect(globePosition(location(-179), view)).not.toBeNull();
  });

});
