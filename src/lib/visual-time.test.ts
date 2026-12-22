import { afterEach, describe, expect, it, vi } from "vitest";
import { FrameClock, projected, SampleClock, scheduleCue } from "./visual-time";
import { beatEnvelope, PositionClock, PULSE_ATTACK_MS } from "./beat-source";

describe("presentation timing", () => {
  afterEach(() => { vi.useRealTimers(); });
  it("hits cue boundaries across 250 ms reports with 0–120 ms transport jitter", () => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    const clock = new SampleClock();
    const positions = new PositionClock();
    const cues = [0.48, 0.76, 1.129, 1.512, 1.831];
    const hits: number[] = [];
    let cancel = () => {};
    for (const [index, jitter] of [0,120,5,99,30,120,10,65].entries()) {
      const sent = index * 250;
      vi.advanceTimersByTime(sent + jitter - Date.now());
      const sample = clock.receive(sent, true, 1, Date.now(), Date.now());
      positions.update(sent / 1000, sample.at, true, sample);
      expect(positions.at(Date.now())).toBeCloseTo(Date.now() / 1000);
      cancel();
      cancel = scheduleCue(sent / 1000, sample, true, t => cues.find(c => c > t), t => {
        if (t >= cues[hits.length]!) hits.push(Date.now());
      }, Date.now);
    }
    vi.advanceTimersByTime(250);
    expect(hits).toHaveLength(cues.length);
    hits.forEach((hit, i) => expect(Math.abs(hit - cues[i]! * 1000)).toBeLessThanOrEqual(20));
    cancel();
  });
  it("replaces a pending boundary on pause, seek, delay and rate changes", () => {
    vi.useFakeTimers();
    vi.setSystemTime(0);
    let hit = -1;
    const arm = (pos: number, playing: boolean, delay: number, rate = 1) =>
      scheduleCue(pos, { at: Date.now(), received: Date.now(), rate, stamped: true }, playing,
        () => 10 + delay, t => { if (t >= 10 + delay) hit = Date.now(); }, Date.now);
    let stop = arm(9.9, true, 0);
    vi.advanceTimersByTime(50); stop();
    stop = arm(9.95, false, 0);
    vi.advanceTimersByTime(500); stop();
    expect(hit).toBe(-1);
    stop = arm(9.5, true, 0);
    vi.advanceTimersByTime(100); stop();
    stop = arm(9.6, true, 0.2, 2);
    vi.advanceTimersByTime(320); stop();
    expect(Math.abs(hit - 950)).toBeLessThanOrEqual(20);
  });
  it("ignores foreign, missing, stepped and stale wall stamps", () => {
    const clock = new SampleClock();
    expect(clock.receive(100, false, 1, 0, 180).at).toBe(0);
    expect(clock.receive(undefined, true, 1, 10, 190).at).toBe(10);
    expect(clock.receive(230, true, 1, 20, 280).at).toBe(20);
    const stale = clock.receive(0, true, 1, 1000, 1260);
    expect(stale.at).toBe(1000);
    expect(projected(3, stale, true, 90000)).toBe(4);
  });
  it("aims the attack peak at the beat on the next refresh", () => {
    const frames = new FrameClock();
    frames.presentation(468, 470);
    expect(frames.presentation(484, 490)).toBe(500);
    const peak = (time: number) => beatEnvelope((time + PULSE_ATTACK_MS) % 500, 500);
    expect(peak(500)).toBe(1);
    expect(peak(484)).toBeLessThan(peak(500));
    expect(peak(516)).toBeLessThan(peak(500));
  });
});
