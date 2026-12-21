import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { folderDisplayName, folderPickMode, pickFolder } from "./folder-picker";

describe("folder picker", () => {
  it("uses the Android system picker inside the app, the native dialog on desktop, typing only on the web", () => {
    expect(folderPickMode(false, { BurrataAndroid: mockAndroidPort({ pickFolder: () => {} }) })).toBe("android");
    expect(folderPickMode(true, {})).toBe("native");
    expect(folderPickMode(false, {})).toBe("text");
  });
  it("shows readable folder names", () => {
    expect(folderDisplayName("/storage/emulated/0/Download/Burrata")).toBe("Download/Burrata");
    expect(folderDisplayName("/storage/1A2B-3C4D/Songs/")).toBe("Songs");
    expect(folderDisplayName("/home/me/Music")).toBe("/home/me/Music");
  });
  it("delegates to the native dialog on desktop and returns null for typing mode", async () => {
    const native = vi.fn(async () => "/home/me/Music");
    expect(await pickFolder("native", native)).toBe("/home/me/Music");
    expect(await pickFolder("text", native)).toBeNull();
  });
});
