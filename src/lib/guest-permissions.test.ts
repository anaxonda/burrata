import { describe, expect, it } from "vitest";
import { allowedFrom } from "./my-permissions";

describe("guest permissions fail closed", () => {
  it("allows nothing for a guest whose permissions are unknown", () => {
    const none = allowedFrom({ kind: "guest", permissions: null });
    expect(none).toMatchObject({ search: false, queue: false, saveToDevice: false, browserPlaylists: false, library: "none" });
  });
  it("still allows everything for an owner or an unknown non-guest", () => {
    expect(allowedFrom(null).search).toBe(true);
    expect(allowedFrom({ kind: "owner", permissions: null }).downloadOnServer).toBe(true);
  });
});
