import { describe, expect, it } from "vitest";
import { isIosDevice, isStandalone } from "./install-app";

it("knows iPhones, and iPads that ask for the desktop site", () => {
  expect(isIosDevice("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) Version/17.0 Safari/604.1", 5)).toBe(true);
  expect(isIosDevice("Mozilla/5.0 (Macintosh; Intel Mac OS X) Version/17 Safari/605", 5)).toBe(true);
  expect(isIosDevice("Mozilla/5.0 (Macintosh; Intel Mac OS X) Version/17 Safari/605", 0)).toBe(false);
});

describe("isStandalone", () => {
  it("reads display-mode and the iOS flag", () => {
    const nav = (standalone?: boolean) => ({ standalone }) as never;
    expect(isStandalone({ matchMedia: () => ({ matches: true }) as never, navigator: nav() })).toBe(true);
    expect(isStandalone({ matchMedia: () => ({ matches: false }) as never, navigator: nav(true) })).toBe(true);
    expect(isStandalone({ matchMedia: () => ({ matches: false }) as never, navigator: nav() })).toBe(false);
  });
});
