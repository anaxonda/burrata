// Every located station on the world map: coordinates in typed arrays, groups worked out once per
// zoom step, and only what is in view drawn. Stations stay in directory order, most listened first.
import { globePosition, mapPosition, maxMapZoom, type MapProjection, type MapView } from "./radio-map";

/** What the core sends: UUIDs, names, country codes and thousandths of latitude and longitude. */
export interface WorldStationList { fetchedAt: number; ids: string[]; names: string[]; countries: string[]; points: number[] }

export interface World {
  ids: string[];
  names: string[];
  countries: string[];
  /** Normalized map position, as stationPoint gives it. */
  x: Float32Array;
  y: Float32Array;
  saved: Uint8Array;
}

/** Side of a grouping square in CSS pixels. */
export const groupSize = 48;

export function readWorld(list: WorldStationList, savedIds: ReadonlySet<string> = new Set()): World {
  const count = Math.min(list.ids.length, list.points.length >> 1);
  const x = new Float32Array(count), y = new Float32Array(count), saved = new Uint8Array(count);
  for (let i = 0; i < count; i++) {
    y[i] = (90 - list.points[2 * i]! / 1000) / 180;
    x[i] = (list.points[2 * i + 1]! / 1000 + 180) / 360;
    if (savedIds.has(`rb:${list.ids[i]}`)) saved[i] = 1;
  }
  return { ids: list.ids, names: list.names, countries: list.countries, x, y, saved };
}

export interface Group {
  x: number;
  y: number;
  count: number;
  saved: number;
  /** Station indexes, most listened first. */
  members: number[];
}

/** The zoom a set of groups is worked out for: halves, so that groups hold still between steps. */
export const groupLevel = (zoom: number) => Math.min(maxMapZoom, 2 ** Math.floor(Math.log2(Math.max(1, zoom))));

/** Stations sharing a square of the flat map at this zoom. The globe draws the same groups. */
export function groupWorld(world: World, level: number, width: number, include?: (index: number) => boolean): Group[] {
  const columns = Math.max(1, Math.round(width * level / groupSize)), rows = Math.max(1, Math.round(columns / 2));
  const cells = new Map<number, Group>();
  for (let i = 0; i < world.x.length; i++) {
    if (include && !include(i)) continue;
    const x = world.x[i]!, y = world.y[i]!;
    const key = Math.min(rows - 1, Math.floor(y * rows)) * columns + Math.min(columns - 1, Math.floor(x * columns));
    let group = cells.get(key);
    if (!group) cells.set(key, group = { x: 0, y: 0, count: 0, saved: 0, members: [] });
    group.x += x;
    group.y += y;
    group.count++;
    group.saved += world.saved[i]!;
    group.members.push(i);
  }
  const groups = [...cells.values()];
  for (const group of groups) {
    group.x /= group.count;
    group.y /= group.count;
  }
  // Drawn in this order, so that groups with a saved station end up on top.
  return groups.sort((a, b) => a.saved - b.saved);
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

/** One canvas, no element per station. A saved station is a heart, also inside a group. */
export function drawGroups(context: CanvasRenderingContext2D, groups: readonly Group[], view: MapView, projection: MapProjection,
  width: number, height: number, colours: GroupColours) {
  context.clearRect(0, 0, width, height);
  context.font = "700 11px system-ui, sans-serif";
  context.textAlign = "center";
  context.textBaseline = "middle";
  context.lineWidth = 2;
  for (const group of groups) {
    const at = projected(group, view, projection, width, height);
    if (!at) continue;
    context.fillStyle = colours.pin;
    context.strokeStyle = colours.ink;
    if (group.count === 1) {
      if (group.saved) heart(context, at.x, at.y, 8);
      else {
        context.beginPath();
        context.arc(at.x, at.y, radius(1), 0, Math.PI * 2);
      }
      context.fill();
      context.stroke();
      continue;
    }
    const label = group.saved ? `${group.count} · ${group.saved}♥` : `${group.count}`;
    const half = Math.max(radius(group.count), label.length * 3.4 + 5), round = radius(group.count);
    context.beginPath();
    context.roundRect(at.x - half, at.y - round, half * 2, round * 2, round);
    context.fill();
    context.stroke();
    if (group.saved) {
      context.strokeStyle = colours.edge;
      context.stroke();
    }
    context.fillStyle = colours.ink;
    context.fillText(label, at.x, at.y);
  }
}

/** The group under a tap, nearest first. */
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
export function zoomIntoGroup(world: World, group: Group, view: MapView, width: number): MapView | null {
  if (group.count < 2) return null;
  const members = new Set(group.members);
  for (let level = groupLevel(view.zoom) * 2; level <= maxMapZoom; level *= 2) {
    const parts = groupWorld(world, level, width, index => members.has(index));
    if (parts.length > 1) return { x: group.x, y: group.y, zoom: level };
  }
  return null;
}
