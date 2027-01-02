import { describe, expect, it } from "vitest";
import { worldView } from "./radio-map";
import { groupAt, groupLevel, groupWorld, readWorld, visibleStations, zoomIntoGroup, type WorldStationList } from "./radio-world";

const list = (points: [number, number][]): WorldStationList => ({
  fetchedAt: 0, ids: points.map((_, i) => `id${i}`), names: points.map((_, i) => `Station ${i}`),
  countries: points.map(() => "FI"), points: points.flatMap(([lat, lon]) => [lat * 1000, lon * 1000]),
});

describe("world station groups", () => {
  const world = readWorld(list([[60.17, 24.94], [60.171, 24.941], [61.5, 23.8], [-33.9, 151.2]]), new Set(["rb:id1"]));

  it("keeps every station in one group or another, and counts the saved ones", () => {
    const groups = groupWorld(world, 1, 360);
    expect(groups.reduce((sum, group) => sum + group.count, 0)).toBe(4);
    expect(groups.map(group => group.saved)).toEqual([0, 1]);
    expect(groups[1]!.members).toEqual([0, 1, 2]);
  });

  it("lists what is in view, most listened first", () => {
    expect(visibleStations(world, worldView, "map", 360, 180)).toEqual([0, 1, 2, 3]);
    expect(visibleStations(world, { x: 0.569, y: 0.166, zoom: 8 }, "map", 360, 180)).toEqual([0, 1, 2]);
    expect(visibleStations(world, { x: 0.569, y: 0.166, zoom: 1 }, "globe", 360, 360)).toEqual([0, 1, 2]);
  });

  it("zooms into a group until it comes apart, and not when its stations share a place", () => {
    const [, north] = groupWorld(world, 1, 360);
    const at = { x: north!.x * 360, y: north!.y * 180 };
    expect(groupAt(groupWorld(world, 1, 360), at.x, at.y, worldView, "map", 360, 180)).toEqual(north);
    const closer = zoomIntoGroup(world, north!, worldView, 360)!;
    expect(closer.zoom).toBeGreaterThan(1);
    const together = readWorld(list([[10, 10], [10, 10]]));
    expect(zoomIntoGroup(together, groupWorld(together, 1, 360)[0]!, worldView, 360)).toBeNull();
    expect([groupLevel(1), groupLevel(3.9), groupLevel(40)]).toEqual([1, 2, 16]);
  });
});
