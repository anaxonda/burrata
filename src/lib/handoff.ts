import type { SavedClientSession } from "./playback-backend";

export const OFFER_TTL_MS = 5 * 60_000;

export function offerRemaining(saved: SavedClientSession, deviceId: string): number {
  const age = Date.now() - Date.parse(saved.updatedAt);
  if (!saved.deviceId || saved.deviceId === deviceId || saved.session?.offerClosed ||
      !saved.session?.queue?.[saved.session.index] || !(age >= 0 && age < OFFER_TTL_MS)) return 0;
  return OFFER_TTL_MS - age;
}
