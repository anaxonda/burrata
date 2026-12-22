import { afterEach, describe, expect, it, vi } from "vitest";
import { randomUuid } from "./uuid";

afterEach(() => vi.unstubAllGlobals());

describe("randomUuid", () => {
  it("uses native randomUUID when available", () => {
    const id = "0c119278-f764-4a56-a1a6-c0d5ef432001";
    const native = vi.fn(() => id);
    const getRandomValues = vi.fn((bytes: Uint8Array) => bytes);
    vi.stubGlobal("crypto", { randomUUID: native, getRandomValues });

    expect(randomUuid()).toBe(id);
    expect(native).toHaveBeenCalledOnce();
    expect(getRandomValues).not.toHaveBeenCalled();
  });

  it("generates an RFC 4122 v4 UUID with getRandomValues when randomUUID is absent", () => {
    const getRandomValues = vi.fn((bytes: Uint8Array) => {
      bytes.fill(0x11);
      return bytes;
    });
    vi.stubGlobal("crypto", { getRandomValues });

    expect(randomUuid()).toBe("11111111-1111-4111-9111-111111111111");
    expect(getRandomValues).toHaveBeenCalledOnce();
    expect(getRandomValues.mock.calls[0]?.[0]).toHaveLength(16);
  });

  it("falls back when a present randomUUID method is unavailable", () => {
    const getRandomValues = vi.fn((bytes: Uint8Array) => {
      bytes.fill(0x11);
      return bytes;
    });
    vi.stubGlobal("crypto", {
      randomUUID: () => { throw new Error("secure context required"); },
      getRandomValues,
    });

    expect(randomUuid()).toBe("11111111-1111-4111-9111-111111111111");
    expect(getRandomValues).toHaveBeenCalledOnce();
  });

  it("fails closed when no cryptographic random source exists", () => {
    vi.stubGlobal("crypto", {});
    expect(() => randomUuid()).toThrow("Cryptographically secure random number generation is unavailable");
  });
});

// The guest page is served over plain HTTP on the local network, where crypto.randomUUID does not exist:
// a direct call throws there. randomUuid() is the one place that may use it.
it("has no direct crypto.randomUUID use outside lib/uuid.ts", () => {
  const sources = import.meta.glob(["../**/*.{ts,svelte}", "!../**/*.test.ts", "!../__*__/**"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
  expect(Object.keys(sources).length).toBeGreaterThan(100);
  const offenders = Object.entries(sources)
    .filter(([path, text]) => !path.endsWith("uuid.ts") && /crypto(\?)?\.randomUUID/.test(text))
    .map(([path]) => path);
  expect(offenders).toEqual([]);
});
