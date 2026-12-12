import { describe, expect, it } from "vitest";
import { phoneLayoutMode } from "./phone.svelte";

describe("phoneLayoutMode", () => {
  it.each([[740, 360], [915, 412], [640, 360]])("is landscape at %ix%i", (w, h) => expect(phoneLayoutMode(w, h)).toBe("landscape"));
  it.each([[360, 740], [412, 915], [360, 640]])("is portrait at %ix%i", (w, h) => expect(phoneLayoutMode(w, h)).toBe("portrait"));
  it("a wide but tall window (tablet) is portrait mode", () => expect(phoneLayoutMode(1000, 800)).toBe("portrait"));
  it("a square or short-but-narrow viewport is portrait", () => { expect(phoneLayoutMode(400, 400)).toBe("portrait"); expect(phoneLayoutMode(300, 500)).toBe("portrait"); });
});
