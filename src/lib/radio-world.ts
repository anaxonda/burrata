// Every located station on the world map: coordinates in typed arrays, groups worked out once per
// zoom step, and only what is in view drawn. Stations stay in directory order, most listened first.
import { globePosition, mapPosition, maxMapZoom, type MapProjection, type MapView } from "./radio-map";

/** What the core sends: one string per column, most votes first, and thousandths of latitude and
 * longitude. UUIDs are 36 characters, country codes two, names one to a line. */
export interface WorldStationList { fetchedAt: number; ids: string; names: string; countries: string; points: number[] }

export interface World {
  count: number;
  /** The directory's UUID of a station. */
  id: (index: number) => string;
  /** Written by strangers: show as text only. */
  name: (index: number) => string;
  country: (index: number) => string;
  /** Degrees, for the one station that was picked. */
  position: (index: number) => { latitude: number; longitude: number };
  /** Normalized map position, as stationPoint gives it. */
  x: Float32Array;
  y: Float32Array;
  saved: Uint8Array;
}

/** Keeps the reply's strings and a few typed arrays: no object and no copy of the text per station. */
export function readWorld(list: WorldStationList, savedIds: ReadonlySet<string> = new Set()): World {
  const { ids, names, countries } = list;
  const count = Math.min(list.points.length >> 1, Math.floor(ids.length / 36));
  const x = new Float32Array(count), y = new Float32Array(count), saved = new Uint8Array(count);
  const starts = new Uint32Array(count + 1);
  const id = (index: number) => ids.slice(36 * index, 36 * index + 36);
  for (let i = 0, at = 0; i < count; i++) {
    y[i] = (90 - list.points[2 * i]! / 1000) / 180;
    x[i] = (list.points[2 * i + 1]! / 1000 + 180) / 360;
    starts[i] = at;
    const end = names.indexOf("\n", at);
    at = end < 0 ? names.length + 1 : end + 1;
    starts[i + 1] = at;
    if (savedIds.size && savedIds.has(`rb:${id(i)}`)) saved[i] = 1;
  }
  return {
    count, id, x, y, saved,
    name: index => names.slice(starts[index]!, starts[index + 1]! - 1),
    country: index => countries.slice(2 * index, 2 * index + 2).trim(),
    // From the map position back to thousandths, which is what was sent.
    position: index => ({
      latitude: Math.round((90 - y[index]! * 180) * 1000) / 1000,
      longitude: Math.round((x[index]! * 360 - 180) * 1000) / 1000,
    }),
  };
}

/** Side of a grouping square in CSS pixels. */
export const groupSize = 48;

export interface Group {
  x: number;
  y: number;
  count: number;
  /** Saved stations are never counted in with others: a group is all saved (one place) or none. */
  saved: boolean;
  /** The first station; the rest are looked up only when the group is tapped. */
  first: number;
}

/** The zoom a set of groups is worked out for: halves, so that groups hold still between steps. */
export const groupLevel = (zoom: number) => Math.min(maxMapZoom, 2 ** Math.floor(Math.log2(Math.max(1, zoom))));

function cells(level: number, width: number) {
  const columns = Math.max(1, Math.round(width * level / groupSize)), rows = Math.max(1, Math.round(columns / 2));
  return (world: World, i: number) => world.saved[i] ? -1 - (world.y[i]! * 180_000 | 0) * 360_001 - (world.x[i]! * 360_000 | 0)
    : Math.min(rows - 1, world.y[i]! * rows | 0) * columns + Math.min(columns - 1, world.x[i]! * columns | 0);
}

/** Stations sharing a square of the flat map at this zoom. The globe draws the same groups. */
export function groupWorld(world: World, level: number, width: number, include?: (index: number) => boolean): Group[] {
  const cell = cells(level, width), found = new Map<number, Group>();
  for (let i = 0; i < world.count; i++) {
    if (include && !include(i)) continue;
    const key = cell(world, i);
    let group = found.get(key);
    if (!group) found.set(key, group = { x: 0, y: 0, count: 0, saved: world.saved[i] === 1, first: i });
    group.x += world.x[i]!;
    group.y += world.y[i]!;
    group.count++;
  }
  const groups = [...found.values()];
  for (const group of groups) {
    group.x /= group.count;
    group.y /= group.count;
  }
  // Drawn in this order, so that saved stations are on top of everything.
  return groups.sort((a, b) => Number(a.saved) - Number(b.saved));
}

/** The stations of one group, most voted first. */
export function groupMembers(world: World, group: Group, level: number, width: number, include?: (index: number) => boolean): number[] {
  const cell = cells(level, width), key = cell(world, group.first), members: number[] = [];
  for (let i = group.first; i < world.count && members.length < group.count; i++) {
    if ((!include || include(i)) && cell(world, i) === key) members.push(i);
  }
  return members;
}

function projected(point: { x: number; y: number }, view: MapView, projection: MapProjection, width: number, height: number) {
  const at = projection === "globe" ? globePosition(point, view, width / height) : mapPosition(point, view);
  if (!at) return null;
  const x = at.x * width, y = at.y * height;
  return x < -groupSize || y < -groupSize || x > width + groupSize || y > height + groupSize ? null : { x, y };
}

/** Stations inside the picture, most listened first. */
export function visibleStations(world: World, view: MapView, projection: MapProjection, width: number, height: number,
  include?: (index: number) => boolean): number[] {
  const found: number[] = [], point = { x: 0, y: 0 };
  for (let i = 0; i < world.x.length; i++) {
    if (include && !include(i)) continue;
    point.x = world.x[i]!;
    point.y = world.y[i]!;
    const at = projected(point, view, projection, width, height);
    if (at && at.x >= 0 && at.y >= 0 && at.x <= width && at.y <= height) found.push(i);
  }
  return found;
}

export interface GroupColours { pin: string; ink: string; edge: string }

const radius = (count: number) => count === 1 ? 4.5 : count < 100 ? 12 : count < 1000 ? 15 : 18;

function heart(context: CanvasRenderingContext2D, x: number, y: number, size: number) {
  context.beginPath();
  context.moveTo(x, y + size);
  context.bezierCurveTo(x - size * 1.9, y - size * 0.2, x - size * 0.7, y - size * 1.4, x, y - size * 0.4);
  context.bezierCurveTo(x + size * 0.7, y - size * 1.4, x + size * 1.9, y - size * 0.2, x, y + size);
  context.closePath();
}

/** One canvas, no element per station. A saved station is a heart at every zoom. */
export function drawGroups(context: CanvasRenderingContext2D, groups: readonly Group[], view: MapView, projection: MapProjection,
  width: number, height: number, colours: GroupColours) {
  context.clearRect(0, 0, width, height);
  context.font = "700 11px system-ui, sans-serif";
  context.textAlign = "center";
  context.textBaseline = "middle";
  context.lineWidth = 2;
  context.fillStyle = colours.pin;
  context.strokeStyle = colours.ink;
  // Single stations share one path: thousands can be on screen at once.
  const marked: [Group, number, number][] = [];
  context.beginPath();
  for (const group of groups) {
    const at = projected(group, view, projection, width, height);
    if (!at) continue;
    if (group.count === 1 && !group.saved) {
      context.moveTo(at.x + radius(1), at.y);
      context.arc(at.x, at.y, radius(1), 0, Math.PI * 2);
    } else marked.push([group, at.x, at.y]);
  }
  context.fill();
  context.stroke();
  for (const [group, x, y] of marked) {
    const label = group.count === 1 ? "" : `${group.count}`;
    context.fillStyle = colours.pin;
    context.strokeStyle = group.saved ? colours.edge : colours.ink;
    if (group.saved) heart(context, x, y, label ? 13 : 8);
    else {
      const round = radius(group.count), half = Math.max(round, label.length * 3.4 + 5);
      context.beginPath();
      context.roundRect(x - half, y - round, half * 2, round * 2, round);
    }
    context.fill();
    context.stroke();
    if (label) {
      context.fillStyle = colours.ink;
      context.fillText(label, x, y);
    }
  }
}

/** The group under a tap, nearest first; of two at one spot, the one drawn on top. */
export function groupAt(groups: readonly Group[], x: number, y: number, view: MapView, projection: MapProjection,
  width: number, height: number): Group | undefined {
  let found: Group | undefined, best = 22 * 22;
  for (const group of groups) {
    const at = projected(group, view, projection, width, height);
    if (!at) continue;
    const distance = (at.x - x) ** 2 + (at.y - y) ** 2;
    if (distance <= best) [found, best] = [group, distance];
  }
  return found;
}

/** Closer in on a tapped group until it comes apart; null when only a list can show its stations. */
export function zoomIntoGroup(world: World, group: Group, members: readonly number[], view: MapView, width: number): MapView | null {
  if (group.count < 2) return null;
  const among = new Set(members);
  for (let level = groupLevel(view.zoom) * 2; level <= maxMapZoom; level *= 2) {
    const parts = groupWorld(world, level, width, index => among.has(index));
    if (parts.length > 1) return { x: group.x, y: group.y, zoom: level };
  }
  return null;
}
