import { describe, expect, it } from "vitest";
import { worldView } from "./radio-map";
import { groupAt, groupLevel, groupMembers, groupWorld, readWorld, visibleStations, zoomIntoGroup, type WorldStationList } from "./radio-world";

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

  it("keeps every station in one group or another, and a saved one on its own", () => {
    const groups = groupWorld(world, 1, 360);
    expect(groups.map(group => [group.count, group.saved])).toEqual([[2, false], [1, false], [1, true]]);
    expect(groupMembers(world, groups[0]!, 1, 360)).toEqual([0, 2]);
    expect(groupMembers(world, groups[2]!, 1, 360)).toEqual([1]);
    const hearts = readWorld(list([[10, 10], [10, 10]]), new Set([`rb:${uuid(0)}`, `rb:${uuid(1)}`]));
    expect(groupWorld(hearts, 16, 360).map(group => [group.count, group.saved])).toEqual([[2, true]]);
  });

  it("lists what is in view, most voted first", () => {
    expect(visibleStations(world, worldView, "map", 360, 180)).toEqual([0, 1, 2, 3]);
    expect(visibleStations(world, { x: 0.569, y: 0.166, zoom: 8 }, "map", 360, 180)).toEqual([0, 1, 2]);
    expect(visibleStations(world, { x: 0.569, y: 0.166, zoom: 1 }, "globe", 360, 360)).toEqual([0, 1, 2]);
  });

  it("zooms into a group until it comes apart, and not when its stations share a place", () => {
    const plain = readWorld(list([[60.17, 24.94], [60.171, 24.941], [61.5, 23.8], [-33.9, 151.2]]));
    const groups = groupWorld(plain, 1, 360), north = groups.find(group => group.count === 3)!;
    expect(groupAt(groups, north.x * 360, north.y * 180, worldView, "map", 360, 180)).toEqual(north);
    const closer = zoomIntoGroup(plain, north, groupMembers(plain, north, 1, 360), worldView, 360)!;
    expect(closer.zoom).toBeGreaterThan(1);
    const together = readWorld(list([[10, 10], [10, 10]])), one = groupWorld(together, 1, 360)[0]!;
    expect(zoomIntoGroup(together, one, [0, 1], worldView, 360)).toBeNull();
    expect([groupLevel(1), groupLevel(3.9), groupLevel(40)]).toEqual([1, 2, 16]);
  });
});
