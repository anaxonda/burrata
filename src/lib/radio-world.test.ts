import { describe, expect, it } from "vitest";
import { worldView } from "./radio-map";
import { groupAt, groupLevel, groupWorld, readWorld, visibleStations, zoomIntoGroup, type WorldStationList } from "./radio-world";

const uuid = (i: number) => `00000000-0000-0000-0000-${String(i).padStart(12, "0")}`;
const list = (points: [number, number][]): WorldStationList => ({
  fetchedAt: 0, ids: points.map((_, i) => uuid(i)).join(""), names: points.map((_, i) => `Station ${i}`).join("\n"),
  countries: points.map((_, i) => i === 1 ? "  " : "FI").join(""), points: points.flatMap(([lat, lon]) => [lat * 1000, lon * 1000]),
});

describe("world station groups", () => {
  const world = readWorld(list([[60.17, 24.94], [60.171, 24.941], [61.5, 23.8], [-33.9, 151.2]]), new Set([`rb:${uuid(1)}`]));

  it("reads each station back out of the columns", () => {
    expect([0, 1, 3].map(world.name)).toEqual(["Station 0", "Station 1", "Station 3"]);
    expect([0, 1].map(world.country)).toEqual(["FI", ""]);
    expect(world.id(3)).toBe(uuid(3));
    expect(world.position(3)).toEqual({ latitude: -33.9, longitude: 151.2 });
    expect([world.count, [...world.saved]]).toEqual([4, [0, 1, 0, 0]]);
  });

  it("keeps every station in one group or another, and counts the saved ones", () => {
    const groups = groupWorld(world, 1, 360);
    expect(groups.reduce((sum, group) => sum + group.count, 0)).toBe(4);
    expect(groups.map(group => group.saved)).toEqual([0, 1]);
    expect(groups[1]!.members).toEqual([0, 1, 2]);
  });

  it("lists what is in view, most voted first", () => {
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
