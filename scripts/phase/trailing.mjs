// Read phase_eval JSONL, emit one record per clip/configuration at zero device delay.
// Use the same lock, 5 ms display sampling and 0.12-cycle jump rule as score.mjs.
import { createInterface } from "node:readline";
import { LivePhaseClock, TempoLock, LiveGridLock } from "../../src/lib/tempo-lock.ts";

for await (const line of createInterface({ input: process.stdin })) {
  const { id, duration, cost, window = 0, cadence = 6, polls } = JSON.parse(line);
  const gated = process.argv.includes("--gate");
  if (gated && (window !== 12 || cadence !== 3)) continue;
  const lock = gated ? new LiveGridLock() : new TempoLock();
  const clock = new LivePhaseClock();
  const beats = [];
  let firstLock = null, live = null, previous = null, jumps = 0, index = 0;
  for (let t = 0; t < duration * 1000; t += 5) {
    if (index < polls.length && t >= (6 + cadence * index) * 1000) {
      const e = polls[index++];
      // Cached replays predate trailingGrid. Only grid fits copied grid
      // confidence into both fields.
      if (gated && e) e.trailingGrid ??= e.confidence === e.beatPhaseConfidence;
      live = lock.feed(e, t);
      if (!live) previous = null;
    }
    if (!live) continue;
    firstLock ??= t / 1000;
    const pos = clock.at(t, live.anchorMs, live.bpm);
    if (previous != null) {
      const delta = pos - previous;
      if (Math.abs(delta - Math.round(delta)) > 0.12) jumps++;
      if (Math.floor(pos) > Math.floor(previous)) beats.push(t / 1000);
    } else if (Math.abs(pos - Math.round(pos)) < 1e-8) beats.push(t / 1000);
    previous = pos;
  }
  console.log(JSON.stringify({ id, window, cadence, duration, cost, firstLock, jumps, beats }));
}
