import type { PendingBackupFrontendPreferences } from "./backup-frontend-preferences";
import type { PendingBackupPlaybackRestore } from "./backup-playback-hydration";
import { timeStartupStep } from "./startup-timing";

type Invoke = <T>(command: string) => Promise<T>;

export function beginBackupStartupReads(invoke: Invoke) {
  const playback = timeStartupStep("hydration.playbackRead", () =>
    invoke<PendingBackupPlaybackRestore | null>("get_backup_playback_restore"));
  const preferences = timeStartupStep("hydration.preferences", () =>
    invoke<PendingBackupFrontendPreferences | null>("get_backup_frontend_preferences"));

  // Mount and the two handoffs race. Keep both rejections handled until App
  // takes ownership, including when the preferences apply step fails first.
  const settled = Promise.allSettled([playback, preferences]);
  return { playback, preferences, settled };
}

export type BackupStartupReads = ReturnType<typeof beginBackupStartupReads>;
