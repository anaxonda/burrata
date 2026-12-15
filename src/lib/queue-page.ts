/** Convert between page-local row positions and logical queue positions. */
export function globalQueueIndex(localIndex: number, offset: number): number {
  return localIndex + offset;
}

export function localQueueIndex(globalIndex: number, offset: number): number {
  return globalIndex - offset;
}

export function queuePageRange(offset: number, length: number, total: number): [number, number] {
  return total === 0 ? [0, 0] : [offset + 1, Math.min(total, offset + length)];
}

/** Keep a user's selected page when a live snapshot refreshes page zero. */
export function queuePageOffsetForSnapshot(preferred: number, total: number, incoming: number): number {
  return preferred > 0 && preferred < total && incoming === 0 ? preferred : incoming;
}
