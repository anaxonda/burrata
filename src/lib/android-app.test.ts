import { describe, expect, it, vi } from "vitest";
import { connectRemote, discoverHost, inAndroidApp, parseRemoteLink, remoteConnectAvailable, scanPairingQr } from "./android-app";

describe("android app helpers", () => {
  it("detects the app by the shell flag", () => {
    expect(inAndroidApp({})).toBe(false);
    expect(inAndroidApp({ __BURRATA_NATIVE_OUTPUT__: true })).toBe(true);
  });
  it("parses an app pairing link and a browser link", () => {
    expect(parseRemoteLink("burrata://pair?address=https%3A%2F%2F192.168.1.5%3A8787&code=ABCD2345&fp=SHA256%3AAA%3ABB"))
      .toEqual({ address: "https://192.168.1.5:8787", code: "ABCD2345", fingerprint: "SHA256:AA:BB" });
    expect(parseRemoteLink("https://host.local:8787/#pair=ABCD2345")).toEqual({ address: "https://host.local:8787", code: "ABCD2345", fingerprint: null });
  });
  it("refuses links that are not https or carry no code", () => {
    expect(parseRemoteLink("http://192.168.1.5:8787/#pair=ABCD")).toBeNull();
    expect(parseRemoteLink("https://host/")).toBeNull();
    expect(parseRemoteLink("burrata://pair?address=http%3A%2F%2Fx&code=A")).toBeNull();
    expect(parseRemoteLink("not a link")).toBeNull();
  });
  it("only calls the native bridge with a valid link", () => {
    const connect = vi.fn(() => "");
    expect(remoteConnectAvailable({ connectRemote: connect })).toBe(true);
    expect(connectRemote("junk", { connectRemote: connect })).not.toBe("");
    expect(connect).not.toHaveBeenCalled();
    expect(connectRemote("https://h:8787/#pair=ABCD", { connectRemote: connect })).toBe("");
    expect(connect).toHaveBeenCalledOnce();
    expect(connectRemote("https://h:8787/#pair=ABCD", {})).toMatch(/not available/);
  });
});

describe("android pairing by number and by QR", () => {
  const g = globalThis as unknown as Record<string, unknown>;
  it("finds the host through the native search and resolves with its address and certificate", async () => {
    const discover = vi.fn(() => { (g.__burrataHostFound as (r: unknown) => void)({ address: "https://192.168.1.5:8787", fingerprint: "AB".repeat(32) }); });
    await expect(discoverHost("12345678", { discoverHost: discover })).resolves.toEqual({ address: "https://192.168.1.5:8787", fingerprint: "AB".repeat(32) });
    expect(discover).toHaveBeenCalledWith("12345678");
    expect(g.__burrataHostFound).toBeUndefined();
  });
  it("reports nothing found, an absent bridge and a search that never answers", async () => {
    await expect(discoverHost("12345678", { discoverHost: () => (g.__burrataHostFound as (r: unknown) => void)({ error: "No device here" }) })).rejects.toThrow("No device here");
    await expect(discoverHost("12345678", {})).rejects.toThrow(/not available/);
    await expect(discoverHost("12345678", { discoverHost: () => {} }, 20)).rejects.toThrow(/No device on this network/);
  });
  it("hands back the scanned text, null when cancelled, and the scanner's error", async () => {
    await expect(scanPairingQr({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ text: "burrata://pair?x" }) })).resolves.toBe("burrata://pair?x");
    await expect(scanPairingQr({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ text: "" }) })).resolves.toBeNull();
    await expect(scanPairingQr({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ error: "no camera" }) })).rejects.toThrow("no camera");
    await expect(scanPairingQr({})).rejects.toThrow(/not available/);
  });
});
