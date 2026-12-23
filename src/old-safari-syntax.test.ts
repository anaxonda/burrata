import { describe, expect, it } from "vitest";

const sources = import.meta.glob(["./**/*.{ts,svelte}", "!./**/*.test.ts"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;

describe("iOS older than 16.4", () => {
  it("meets no regular-expression lookbehind, which would stop the app from loading", () => {
    expect(Object.keys(sources).length).toBeGreaterThan(100);
    expect(Object.entries(sources).filter(([, text]) => /\(\?<[=!]/.test(text)).map(([path]) => path)).toEqual([]);
  });
});
