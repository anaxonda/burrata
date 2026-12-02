export type BackupSettingsContentState = "pending" | "rendered" | "loadFailed" | "unavailable";

export function backupSettingsRoot(document: Document): Element | null {
  const roots = document.querySelectorAll("#backup-settings");
  const root = roots[0];
  return roots.length === 1 && root?.isConnected && root.closest(".settings") ? root : null;
}

export function backupSettingsContentState(
  document: Document,
  expectedRoot: Element | null,
  routeStillOwned: boolean,
): BackupSettingsContentState {
  if (!routeStillOwned || !expectedRoot || backupSettingsRoot(document) !== expectedRoot) {
    return "unavailable";
  }

  const branches: BackupSettingsContentState[] = [];
  for (const child of expectedRoot.children) {
    if (child.matches('.lazy-view-status[role="status"]')) branches.push("pending");
    if (child.matches('.lazy-view-error[role="alert"]')) branches.push("loadFailed");
    if (child.matches("section.backup-restore")) {
      const cards = child.querySelectorAll(
        ':scope > section.backup-card[aria-labelledby="create-backup-title"] > h3#create-backup-title',
      );
      for (const card of cards) if (card.isConnected) branches.push("rendered");
    }
  }
  return branches.length === 1 ? (branches[0] ?? "unavailable") : "unavailable";
}
