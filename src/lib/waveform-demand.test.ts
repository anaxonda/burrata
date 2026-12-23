import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createWaveformDemand } from "./waveform-demand";

function fakeDoc() {
  let listener: (() => void) | undefined;
  const doc = {
    hidden: false,
    addEventListener: (_: string, fn: () => void) => { listener = fn; },
    removeEventListener: () => { listener = undefined; },
  };
  return { doc: doc as unknown as Document, hide(value: boolean) { doc.hidden = value; listener?.(); } };
}

describe("waveform demand reporter", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("sends nothing until a view opens, then debounces to one call", () => {
    const send = vi.fn();
    const demand = createWaveformDemand({ send, clientId: "c1", doc: fakeDoc().doc });
    vi.advanceTimersByTime(5000);
    expect(send).not.toHaveBeenCalled();
    demand.set(true); demand.set(false); demand.set(true);
    vi.advanceTimersByTime(299);
    expect(send).not.toHaveBeenCalled();
    vi.advanceTimersByTime(2);
    expect(send).toHaveBeenCalledTimes(1);
    expect(send).toHaveBeenLastCalledWith(true, "c1");
    demand.dispose();
  });

  it("renews the lease while visible and reports inactive when the view closes", () => {
    const send = vi.fn();
    const demand = createWaveformDemand({ send, clientId: "c1", doc: fakeDoc().doc });
    demand.set(true);
    vi.advanceTimersByTime(300);
    vi.advanceTimersByTime(20_000);
    expect(send).toHaveBeenCalledTimes(2);
    demand.set(false);
    vi.advanceTimersByTime(300);
    expect(send).toHaveBeenLastCalledWith(false, "c1");
    const calls = send.mock.calls.length;
    vi.advanceTimersByTime(60_000);
    expect(send.mock.calls.length).toBe(calls);
    demand.dispose();
  });

  it("treats a hidden page as not active and resumes when shown", () => {
    const send = vi.fn();
    const page = fakeDoc();
    const demand = createWaveformDemand({ send, clientId: "c1", doc: page.doc });
    demand.set(true);
    vi.advanceTimersByTime(300);
    page.hide(true);
    vi.advanceTimersByTime(300);
    expect(send).toHaveBeenLastCalledWith(false, "c1");
    page.hide(false);
    vi.advanceTimersByTime(300);
    expect(send).toHaveBeenLastCalledWith(true, "c1");
    demand.dispose();
  });

  it("releases the lease on dispose", () => {
    const send = vi.fn();
    const demand = createWaveformDemand({ send, clientId: "c1", doc: fakeDoc().doc });
    demand.set(true);
    vi.advanceTimersByTime(300);
    demand.dispose();
    expect(send).toHaveBeenLastCalledWith(false, "c1");
  });
});

it("polls provisional grids for every demand consumer including pulse and ring alone", async () => {
  const { default: app } = await import("../App.svelte?raw");
  const visibility = app.slice(app.indexOf("const waveformDemandWanted"), app.indexOf("const waveformDemand ="));
  expect(visibility).toContain('npBeatPulse !== "off" || npBeatRing !== "off"');
  expect(app).toContain("waveformDemand.set(waveformDemandWanted)");
  const polling = app.slice(app.indexOf("const observerBinding = observedWaveformBinding"), app.indexOf("const previewOwner = cachedStreamAnalysisCurrentOwnerKey"));
  expect(polling).toContain("if (!waveformDemandWanted) return;");
  expect(polling).not.toContain("!waveformEnabled && !npGridBar");
});

it("revokes a model lease synchronously before Android can freeze timers", () => {
  const page = fakeDoc();
  const send = vi.fn();
  const demand = createWaveformDemand({ doc: page.doc, clientId: "beats-1-accurate-test", send, debounceMs: 0 });
  demand.set(true);
  page.hide(true);
  expect(send.mock.calls.map(call => call[0])).toEqual([true, false]);
  demand.dispose();
});
