import { describe, expect, it, vi } from "vitest";

describe("restoreSavedOnce", () => {
  it("applies a saved panel state once per list and session, and leaves lists with no saved state alone", async () => {
    const { restoreSavedOnce, resetRestoredForTests } = await import("./list-filter-bridge");
    const { saveState, defaultState } = await import("./list-filters");
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => store.set(key, value), removeItem: (key: string) => store.delete(key) });
    resetRestoredForTests();
    const spec = { id: "restore-me", sorts: [{ id: "name" }, { id: "plays" }], defaultSort: "name" };
    const apply = vi.fn();
    expect(restoreSavedOnce(spec, apply)).toBe(false);
    expect(apply).not.toHaveBeenCalled();
    resetRestoredForTests();
    saveState(spec, { ...defaultState(spec), sort: "plays", dir: "desc" });
    expect(restoreSavedOnce(spec, apply)).toBe(true);
    expect(apply).toHaveBeenCalledWith(expect.objectContaining({ sort: "plays", dir: "desc" }));
    expect(restoreSavedOnce(spec, apply)).toBe(false);
    expect(apply).toHaveBeenCalledTimes(1);
    vi.unstubAllGlobals();
  });
});
