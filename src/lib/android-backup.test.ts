import { mockAndroidPort } from "./mock-android-port";
import { describe, expect, it, vi } from "vitest";
import { androidBackupPickerAvailable, pickAndroidBackupFile, saveAndroidBackupFile } from "./android-backup";

type Host = Parameters<typeof pickAndroidBackupFile>[0];

describe("Android backup picker bridge", () => {
  it("is unavailable without the native bridge", () => {
    expect(androidBackupPickerAvailable({} as Host)).toBe(false);
    expect(androidBackupPickerAvailable({ BurrataAndroid: mockAndroidPort({ pickBackupFile: () => {} }) } as Host)).toBe(true);
  });

  it("resolves the app-storage path the shell copied the picked file to", async () => {
    const host = {} as NonNullable<Host>;
    host.BurrataAndroid = mockAndroidPort({ pickBackupFile: () => host.__burrataBackupPicked?.(JSON.stringify({ path: "/data/user/0/app/files/backup-import/a.burrata-backup" })) });
    await expect(pickAndroidBackupFile(host)).resolves.toBe("/data/user/0/app/files/backup-import/a.burrata-backup");
    expect(host.__burrataBackupPicked).toBeUndefined();
  });

  it("resolves null when the picker is cancelled and throws the shell's error", async () => {
    const cancelled = {} as NonNullable<Host>;
    cancelled.BurrataAndroid = mockAndroidPort({ pickBackupFile: () => cancelled.__burrataBackupPicked?.("{}") });
    await expect(pickAndroidBackupFile(cancelled)).resolves.toBeNull();
    const failed = {} as NonNullable<Host>;
    failed.BurrataAndroid = mockAndroidPort({ pickBackupFile: () => failed.__burrataBackupPicked?.(JSON.stringify({ error: "That is not a Burrata backup" })) });
    await expect(pickAndroidBackupFile(failed)).rejects.toThrow("That is not a Burrata backup");
  });

  it("refuses without the bridge and times out when the shell never answers", async () => {
    await expect(pickAndroidBackupFile({} as Host)).rejects.toThrow("not available");
    vi.useFakeTimers();
    const host = { BurrataAndroid: mockAndroidPort({ pickBackupFile: () => {} }) } as Host;
    const pending = expect(pickAndroidBackupFile(host, 50)).rejects.toThrow("did not answer");
    await vi.advanceTimersByTimeAsync(60);
    await pending;
    vi.useRealTimers();
  });

  it("saves the newest backup to a chosen document and reports its name", async () => {
    const host = {} as NonNullable<Host>;
    const saved = vi.fn((_name: string) => host.__burrataBackupSaved?.(JSON.stringify({ label: "Documents/Burrata.burrata-backup" })));
    host.BurrataAndroid = mockAndroidPort({ saveBackupFile: saved });
    await expect(saveAndroidBackupFile("", host)).resolves.toBe("Documents/Burrata.burrata-backup");
    expect(saved).toHaveBeenCalledWith("");
  });
});
