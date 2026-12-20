import { describe, expect, it } from "vitest";
import { androidOutputRoute, ensureAndroidMic } from "./android-output";

describe("android output bridge", () => {
  it("reads the route and ignores a missing or broken bridge", () => {
    const route = JSON.stringify({ key: "android:8:Buds", label: "Buds", kind: "bluetooth", latencyMs: 210.4 });
    expect(androidOutputRoute({ BurrataAndroid: { outputRoute: () => route } })).toEqual({ key: "android:8:Buds", label: "Buds", kind: "bluetooth", latencyMs: 210 });
    expect(androidOutputRoute({})).toBeNull();
    expect(androidOutputRoute({ BurrataAndroid: { outputRoute: () => "{nope" } })).toBeNull();
    expect(androidOutputRoute({ BurrataAndroid: { outputRoute: () => "" } })).toBeNull();
  });
  it("asks for the microphone only when it is not allowed yet", async () => {
    expect(await ensureAndroidMic({ BurrataAndroid: { micAllowed: () => true, requestMic: () => { throw new Error("asked"); } } })).toBe(true);
    const host: any = { BurrataAndroid: { micAllowed: () => false, requestMic: () => queueMicrotask(() => host.__burrataMicResult(false)) } };
    expect(await ensureAndroidMic(host)).toBe(false);
    const grant: any = { BurrataAndroid: { micAllowed: () => false, requestMic: () => queueMicrotask(() => grant.__burrataMicResult(true)) } };
    expect(await ensureAndroidMic(grant)).toBe(true);
  });
  it("does not gate outside the Android app", async () => { expect(await ensureAndroidMic({})).toBe(true); });
});
