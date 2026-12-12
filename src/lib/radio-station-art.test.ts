import { describe, expect, it, vi, beforeEach } from "vitest";

const call = vi.fn();
vi.mock("./api", () => ({ call: (...args: unknown[]) => call(...args) }));

import { directStationLogo, radioCover, resetStationLogoCache, resolveStationLogo } from "./radio-station-art";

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
  it("runs at most three lookups at once", async () => {
    let active = 0, peak = 0;
    call.mockImplementation(() => { active++; peak = Math.max(peak, active); return new Promise(r => setTimeout(() => { active--; r("data:image/png;base64,AA"); }, 5)); });
    await Promise.all(["a", "b", "c", "d", "e", "f"].map(resolveStationLogo));
    expect(peak).toBeLessThanOrEqual(3);
  });
});
