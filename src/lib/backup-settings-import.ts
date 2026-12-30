import type { SettingsImportSelection } from "../BackupRestore.svelte";
import { call } from "./api";

export const settingsImports = new EventTarget();

export async function importBackupSettings(previewId: string, selection: SettingsImportSelection) {
  const result = await call<{ frontendPreferences?: Record<string, unknown> }>("apply_backup_settings", { previewId, selection });
  // The native policy is already committed, even if frontend hydration later fails.
  settingsImports.dispatchEvent(new Event("applied"));
  return result;
}
