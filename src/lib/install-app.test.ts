import { describe, expect, it, vi } from "vitest";
import { createInstallPrompt, installHint, isIosSafari, isStandalone, type InstallEnvironment } from "./install-app";

const IPHONE_SAFARI = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1";
const IPHONE_CHROME = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/120.0 Mobile/15E148 Safari/604.1";
const ANDROID = "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 Chrome/120.0 Mobile Safari/537.36";
const env = (over: Partial<InstallEnvironment> = {}): InstallEnvironment => ({ browser: true, userAgent: ANDROID, maxTouchPoints: 5, standalone: false, promptAvailable: false, ...over });

describe("installHint", () => {
  it("offers the Chrome prompt only when one is held", () => {
    expect(installHint(env({ promptAvailable: true }))).toEqual({ kind: "prompt" });
    expect(installHint(env())).toEqual({ kind: "none" });
  });
  it("shows the Share instructions on iOS Safari", () => {
    expect(installHint(env({ userAgent: IPHONE_SAFARI }))).toEqual({ kind: "ios" });
    expect(isIosSafari("Mozilla/5.0 (Macintosh; Intel Mac OS X) Version/17 Safari/605", 5)).toBe(true);
    expect(isIosSafari("Mozilla/5.0 (Macintosh; Intel Mac OS X) Version/17 Safari/605", 0)).toBe(false);
  });
  it("hides on other iOS browsers", () => {
    expect(installHint(env({ userAgent: IPHONE_CHROME }))).toEqual({ kind: "none" });
  });
  it("hides when already installed or inside an app", () => {
    expect(installHint(env({ standalone: true, promptAvailable: true }))).toEqual({ kind: "none" });
    expect(installHint(env({ browser: false, promptAvailable: true }))).toEqual({ kind: "none" });
    expect(installHint(env({ browser: false, userAgent: IPHONE_SAFARI }))).toEqual({ kind: "none" });
  });
});

describe("isStandalone", () => {
  it("reads display-mode and the iOS flag", () => {
    const nav = (standalone?: boolean) => ({ standalone }) as never;
    expect(isStandalone({ matchMedia: () => ({ matches: true }) as never, navigator: nav() })).toBe(true);
    expect(isStandalone({ matchMedia: () => ({ matches: false }) as never, navigator: nav(true) })).toBe(true);
    expect(isStandalone({ matchMedia: () => ({ matches: false }) as never, navigator: nav() })).toBe(false);
  });
});

describe("createInstallPrompt", () => {
  it("holds the event, prompts once and clears after install", async () => {
    const target = new EventTarget();
    const prompt = createInstallPrompt(target);
    const changed = vi.fn();
    prompt.subscribe(changed);
    const event = Object.assign(new Event("beforeinstallprompt", { cancelable: true }), {
      prompt: vi.fn().mockResolvedValue(undefined),
      userChoice: Promise.resolve({ outcome: "accepted" as const }),
    });
    target.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
    expect(prompt.available()).toBe(true);
    expect(await prompt.install()).toBe(true);
    expect(event.prompt).toHaveBeenCalledTimes(1);
    expect(prompt.available()).toBe(false);
    expect(await prompt.install()).toBe(false);
  });
  it("forgets the event once the app is installed", () => {
    const target = new EventTarget();
    const prompt = createInstallPrompt(target);
    target.dispatchEvent(Object.assign(new Event("beforeinstallprompt"), { prompt: vi.fn(), userChoice: Promise.resolve({ outcome: "dismissed" }) }));
    expect(prompt.available()).toBe(true);
    target.dispatchEvent(new Event("appinstalled"));
    expect(prompt.available()).toBe(false);
  });
});
