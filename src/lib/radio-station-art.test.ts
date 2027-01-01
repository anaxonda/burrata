import { describe, expect, it, vi, beforeEach } from "vitest";

const call = vi.fn();
vi.mock("./api", () => ({ call: (...args: unknown[]) => call(...args) }));

import { createStationLogoResolver, directStationLogo, radioCover, resetStationLogoCache, resolveStationLogo } from "./radio-station-art";

beforeEach(() => { call.mockReset(); resetStationLogoCache(); });

describe("radio cover fallback order", () => {
  it("prefers the song artwork, then the station logo, then nothing", () => {
    expect(radioCover({ songArtwork: "https://x/song.jpg", stationLogo: "data:image/png;base64,AA" })).toBe("https://x/song.jpg");
    expect(radioCover({ songArtwork: "", stationLogo: "data:image/png;base64,AA" })).toBe("data:image/png;base64,AA");
    expect(radioCover({ songArtwork: null, stationLogo: null })).toBeNull();
  });
});

describe("direct station logos", () => {
  it("accepts https and data images only (plain http is blocked by the page policy)", () => {
    expect(directStationLogo("https://a/logo.png")).toBe("https://a/logo.png");
    expect(directStationLogo("data:image/png;base64,AA")).toBe("data:image/png;base64,AA");
    expect(directStationLogo("http://a/logo.png")).toBe("");
    expect(directStationLogo(null)).toBe("");
  });
});

describe("resolved station logos", () => {
  it("asks the host once per station and keeps the answer", async () => {
    call.mockResolvedValue("data:image/png;base64,AA");
    expect(await resolveStationLogo("s1")).toBe("data:image/png;base64,AA");
    expect(await resolveStationLogo("s1")).toBe("data:image/png;base64,AA");
    expect(call).toHaveBeenCalledTimes(1);
    expect(call).toHaveBeenCalledWith("resolve_radio_station_artwork", { stationId: "s1" });
  });
  it("retries later when the host had nothing", async () => {
    call.mockResolvedValueOnce(null).mockResolvedValueOnce("data:image/png;base64,BB");
    expect(await resolveStationLogo("s2")).toBeNull();
    await Promise.resolve();
    expect(await resolveStationLogo("s2")).toBe("data:image/png;base64,BB");
  });
  it("keeps loading past a stalled station with at most two requests", async () => {
    let release!: (image: null) => void;
    const image = "data:image/png;base64,AA";
    call.mockReturnValueOnce(new Promise(resolve => { release = resolve; }))
      .mockRejectedValueOnce(new Error("offline")).mockResolvedValue(image);
    const slow = resolveStationLogo("slow");
    expect(resolveStationLogo("slow")).toBe(slow);
    const failed = resolveStationLogo("failed");
    const fast = resolveStationLogo("fast");
    expect(call).toHaveBeenCalledTimes(2);
    expect(await failed).toBeNull();
    expect(await fast).toBe(image);
    release(null);
    expect(await slow).toBeNull();
  });

  it("discards work from revoked guest access and keeps station art within its resolver", async () => {
    const image = "data:image/png;base64,AA", later = "data:image/png;base64,BB";
    const grant = new AbortController();
    let finishFirst!: (image: string) => void;
    const first = createStationLogoResolver(() => new Promise(resolve => { finishFirst = resolve; }), grant.signal);
    const pending = first.resolve("shared:main");
    grant.abort();
    const next = createStationLogoResolver(vi.fn().mockResolvedValue(later), new AbortController().signal);
    finishFirst(image);
    expect(await pending).toBeNull();
    expect(await first.resolve("shared:main")).toBeNull();
    expect(await next.resolve("shared:main")).toBe(later);
  });

});
