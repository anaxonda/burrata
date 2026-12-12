import { describe, expect, it } from "vitest";
import {
  clearMissingRootDismissal, loadMissingRootDismissals, recordMissingRootDismissal,
  reconcileMissingRootDismissals, saveMissingRootDismissals, shouldShowMissingRootNotice,
} from "./missing-root-notice";

const root = "/home/loki/Music/dj";
const fp = (missingCount: number, rootMissing = false) => ({ missingCount, rootMissing });

describe("missing root notice", () => {
  it("shows when never dismissed", () => {
    expect(shouldShowMissingRootNotice(root, fp(10), {})).toBe(true);
  });
  it("hides the same set after dismiss, across restarts", () => {
    const stored = new Map<string, string>();
    const storage = { getItem: (k: string) => stored.get(k) ?? null, setItem: (k: string, v: string) => void stored.set(k, v) };
    saveMissingRootDismissals(storage, recordMissingRootDismissal(root, fp(10), {}));
    const d = loadMissingRootDismissals(storage);
    expect(shouldShowMissingRootNotice(root, fp(10), d)).toBe(false);
    expect(shouldShowMissingRootNotice(root, fp(8), d)).toBe(false);
  });
  it("shows when the missing set grew", () => {
    const d = recordMissingRootDismissal(root, fp(10), {});
    expect(shouldShowMissingRootNotice(root, fp(11), d)).toBe(true);
  });
  it("lowered count becomes the new baseline", () => {
    const d = recordMissingRootDismissal(root, fp(10), {});
    const r = reconcileMissingRootDismissals(new Map([[root, fp(5)]]), d);
    expect(shouldShowMissingRootNotice(root, fp(7), r)).toBe(true);
  });
  it("shows again when cleared then recurs", () => {
    const d = recordMissingRootDismissal(root, fp(10), {});
    const r = reconcileMissingRootDismissals(new Map([[root, { ...fp(0), triggered: false }]]), d);
    expect(r).toEqual({});
    expect(shouldShowMissingRootNotice(root, fp(10), r)).toBe(true);
  });
  it("don't remind suppresses growth until cleared or re-enabled", () => {
    const d = recordMissingRootDismissal(root, fp(10), {}, true);
    expect(shouldShowMissingRootNotice(root, fp(500), d)).toBe(false);
    expect(reconcileMissingRootDismissals(new Map([[root, fp(500)]]), d)[root].dontRemind).toBe(true);
    expect(shouldShowMissingRootNotice(root, fp(500), clearMissingRootDismissal(root, d))).toBe(true);
    expect(shouldShowMissingRootNotice(root, fp(500), reconcileMissingRootDismissals(new Map([[root, { ...fp(0), triggered: false }]]), d))).toBe(true);
  });
  it("tolerates corrupt storage", () => {
    expect(loadMissingRootDismissals({ getItem: () => "{nope" })).toEqual({});
  });
});

it("keeps omitted roots and opt-outs, and rearms a recovered folder's disappearance", () => {
  const d = recordMissingRootDismissal(root, fp(10, true), {});
  expect(reconcileMissingRootDismissals(new Map(), d)).toEqual(d);
  const muted = recordMissingRootDismissal(root, fp(10), {}, true);
  expect(reconcileMissingRootDismissals(new Map(), muted)).toEqual(muted);
  const present = reconcileMissingRootDismissals(new Map([[root, fp(10)]]), d);
  expect(shouldShowMissingRootNotice(root, fp(10, true), present)).toBe(true);
});
