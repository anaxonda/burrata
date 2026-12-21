import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it } from "vitest";
import { androidOutputRoute, ensureAndroidMic } from "./android-output";

describe("android output bridge", () => {
  it("reads the route and ignores a missing or broken bridge", async () => {
    const route = JSON.stringify({ key: "android:8:Buds", label: "Buds", kind: "bluetooth", latencyMs: 210.4 });
    expect(await androidOutputRoute({ BurrataAndroid: mockAndroidPort({ outputRoute: () => route }) })).toEqual({ key: "android:8:Buds", label: "Buds", kind: "bluetooth", latencyMs: 210 });
    expect(await androidOutputRoute({})).toBeNull();
    expect(await androidOutputRoute({ BurrataAndroid: mockAndroidPort({ outputRoute: () => "{nope" }) })).toBeNull();
    expect(await androidOutputRoute({ BurrataAndroid: mockAndroidPort({ outputRoute: () => "" }) })).toBeNull();
  });
  it("asks for the microphone only when it is not allowed yet", async () => {
    expect(await ensureAndroidMic({ BurrataAndroid: mockAndroidPort({ micAllowed: () => true, requestMic: () => { throw new Error("asked"); } }) })).toBe(true);
    const host: any = { BurrataAndroid: mockAndroidPort({ micAllowed: () => false, requestMic: () => queueMicrotask(() => host.__burrataMicResult(false)) }) };
    expect(await ensureAndroidMic(host)).toBe(false);
    const grant: any = { BurrataAndroid: mockAndroidPort({ micAllowed: () => false, requestMic: () => queueMicrotask(() => grant.__burrataMicResult(true)) }) };
    expect(await ensureAndroidMic(grant)).toBe(true);
  });
  it("does not gate outside the Android app", async () => { expect(await ensureAndroidMic({})).toBe(true); });
});
