import { describe, expect, it } from "vitest";
import { fullscreenOffer, IOS_FULLSCREEN_HINT } from "./web-fullscreen";

const env = { browser: true, standalone: false, apiAvailable: true, ios: false };
describe("web full screen offer", () => {
  it("uses the Fullscreen API in a browser", () => expect(fullscreenOffer(env)).toEqual({ kind: "api" }));
  it("shows the home-screen hint where there is no API (iPhone Safari)", () =>
    expect(fullscreenOffer({ ...env, apiAvailable: false, ios: true })).toEqual({ kind: "hint", text: IOS_FULLSCREEN_HINT }));
  it("is hidden in the desktop and Android apps (not a browser)", () => expect(fullscreenOffer({ ...env, browser: false })).toEqual({ kind: "none" }));
  it("is hidden when the web app already runs standalone", () => {
    expect(fullscreenOffer({ ...env, standalone: true })).toEqual({ kind: "none" });
    expect(fullscreenOffer({ ...env, standalone: true, apiAvailable: false, ios: true })).toEqual({ kind: "none" });
  });
  it("is hidden when nothing can be offered", () => expect(fullscreenOffer({ ...env, apiAvailable: false })).toEqual({ kind: "none" }));
  it("has the exact hint text", () => expect(IOS_FULLSCREEN_HINT).toBe("Use Share → Add to Home Screen to open Burrata without browser bars"));
});
