import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { connectRemote, inAndroidApp, parseRemoteLink, remoteConnectAvailable, scanPairingQr } from "./android-app";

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
  it("only calls the native bridge with a valid link", async () => {
    const connect = vi.fn(() => "");
    expect(remoteConnectAvailable(mockAndroidPort({ connectRemote: connect }))).toBe(true);
    expect(await connectRemote("junk", mockAndroidPort({ connectRemote: connect }))).not.toBe("");
    expect(connect).not.toHaveBeenCalled();
    expect(await connectRemote("https://h:8787/#pair=ABCD", mockAndroidPort({ connectRemote: connect }))).toBe("");
    expect(connect).toHaveBeenCalledOnce();
    expect(await connectRemote("https://h:8787/#pair=ABCD", undefined)).toMatch(/not available/);
  });
});

describe("android pairing by QR", () => {
  const g = globalThis as unknown as Record<string, unknown>;
  it("hands back the scanned text, null when cancelled, and the scanner's error", async () => {
    await expect(scanPairingQr(mockAndroidPort({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ text: "burrata://pair?x" }) }))).resolves.toBe("burrata://pair?x");
    await expect(scanPairingQr(mockAndroidPort({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ text: "" }) }))).resolves.toBeNull();
    await expect(scanPairingQr(mockAndroidPort({ scanQr: () => (g.__burrataQrScanned as (r: unknown) => void)({ error: "no camera" }) }))).rejects.toThrow("no camera");
    await expect(scanPairingQr(undefined)).rejects.toThrow(/not available/);
  });
});
