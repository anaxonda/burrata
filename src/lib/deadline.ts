/** A request that never answers must still end: reject after `ms` and tell the caller to cancel the work. */
export async function withDeadline<T>(work: Promise<T>, ms: number, message: string, onExpire?: () => void): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const expired = new Promise<never>((_, reject) => {
    timer = setTimeout(() => { onExpire?.(); reject(new Error(message)); }, ms);
  });
  try { return await Promise.race([work, expired]); }
  finally { clearTimeout(timer); }
}
