export interface PositionSample {
  at: number;
  received: number;
  rate: number;
  stamped: boolean;
}

/** Only the local shell shares the engine's wall clock. Convert once to
 * monotonic time and discard ambiguous samples across clock steps/sleep. */
export class SampleClock {
  private offset?: number;
  receive(stamp: number | undefined, local: boolean, rate = 1,
          now = performance.now(), wall = Date.now()): PositionSample {
    const offset = wall - now;
    const stable = this.offset == null || Math.abs(offset - this.offset) < 20;
    this.offset = offset;
    const age = wall - (stamp ?? NaN);
    const stamped = local && stable && age >= 0 && age <= 500;
    return { at: stamped ? now - age : now, received: now,
      rate: Number.isFinite(rate) && rate > 0 ? rate : 1, stamped };
  }
}

export function projected(position: number, sample: PositionSample, playing: boolean, now: number) {
  return position + (playing ? Math.max(0, Math.min(1000, now - sample.at)) * sample.rate / 1000 : 0);
}

/** A single pending wakeup. A fresh sample replaces this schedule, so
 * extrapolation never continues indefinitely when updates stop. */
export function scheduleCue(position: number, sample: PositionSample, playing: boolean,
    next: (seconds: number) => number | undefined, show: (seconds: number) => void,
    now = () => performance.now()) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  function refresh() {
    const time = now();
    const current = projected(position, sample, playing, time);
    show(current);
    if (!playing) return;
    const boundary = next(current);
    if (boundary == null || boundary <= current) return;
    const due = sample.at + (boundary - position) * 1000 / sample.rate;
    if (due <= sample.at + 1000) timer = setTimeout(refresh, Math.max(1, Math.ceil(due - time)));
  }
  refresh();
  return () => clearTimeout(timer);
}

/** rAF timestamps can precede execution. Estimate the next refresh using
 * consecutive callbacks, including the callbacks skipped by the draw cap. */
export class FrameClock {
  private last = NaN;
  private interval = 0;
  presentation(frame: number, now = performance.now()) {
    const delta = frame - this.last;
    this.last = frame;
    if (delta > 0 && delta <= 50) {
      this.interval = this.interval ? this.interval * 0.8 + delta * 0.2 : delta;
    } else this.interval = 0;
    return Math.max(now, frame + this.interval);
  }
}
