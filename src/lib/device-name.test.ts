import { describe, expect, it } from "vitest";
import { deviceNameFromUserAgent, isOldBrowserName, renameOldBrowser, uniqueDeviceName } from "./device-name";

describe("device names", () => {
  it("derives a human name from the user agent", () => {
    expect(deviceNameFromUserAgent("Mozilla/5.0 (Android 14; Mobile; rv:128.0) Gecko/128.0 Firefox/128.0")).toBe("Firefox on Android");
    expect(deviceNameFromUserAgent("Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1")).toBe("Safari on iPhone");
    expect(deviceNameFromUserAgent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36")).toBe("Chrome on Windows");
    expect(deviceNameFromUserAgent("Mozilla/5.0 (Windows NT 10.0) AppleWebKit/537.36 Chrome/126.0 Safari/537.36 Edg/126.0")).toBe("Edge on Windows");
    expect(deviceNameFromUserAgent("Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/AP1A; wv) AppleWebKit/537.36 Version/4.0 Chrome/126.0 Mobile Safari/537.36")).toBe("Burrata on Android");
    expect(deviceNameFromUserAgent("")).toBe("Browser");
  });

  it("adds a short suffix only when two names collide", () => {
    expect(uniqueDeviceName("Firefox on Android", ["Chrome on Windows"])).toBe("Firefox on Android");
    expect(uniqueDeviceName("Firefox on Android", ["firefox on android"])).toBe("Firefox on Android (2)");
    expect(uniqueDeviceName("Firefox on Android", ["Firefox on Android", "Firefox on Android (2)"])).toBe("Firefox on Android (3)");
  });

  it("renames an old platform-and-id browser name once, numbering on a collision", async () => {
    const tried: string[] = [];
    const taken = new Set(["Firefox on Android"]);
    const rename = async (name: string) => { tried.push(name); if (taken.has(name)) throw new Error("exists"); };
    const ua = "Mozilla/5.0 (Android 14; Mobile; rv:128.0) Gecko/128.0 Firefox/128.0";
    expect(await renameOldBrowser(rename, "Linux armv81 f9fa94", ua)).toBe("Firefox on Android (2)");
    expect(tried).toEqual(["Firefox on Android", "Firefox on Android (2)"]);
    // A readable name is left alone.
    expect(await renameOldBrowser(rename, "Studio laptop", ua)).toBeNull();
    expect(isOldBrowserName("MacIntel 0a1b2c")).toBe(true);
  });
});
