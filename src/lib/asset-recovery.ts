import type { PlaybackBackend } from "./playback-backend";
import { webDevice } from "./web-device.svelte";

export function installAssetRecovery(getBackend: () => PlaybackBackend | undefined, reload: () => void) {
  // A tab can outlive a deployment. Retry missing chunks once per tab,
  // without interrupting playback or a speaker transfer.
  let stopWaiting: (() => void) | undefined;
  function recoverAssets(event?: Event) {
    if (!navigator.onLine || document.querySelector("[data-party-speaker]") || webDevice.partyView?.speakerAvailable) return;
    try {
      const key = "burrata.assetReload";
      if (sessionStorage.getItem(key)) return;
      const backend = getBackend();
      // App can still start queue radio asynchronously after a natural end.
      if (backend && !["idle", "paused", "failed"].includes(backend.snapshot().status)) {
        // A failed track publishes "failed" before starting its successor synchronously.
        // Recheck after that transition so only a terminal failure permits a reload.
        stopWaiting ??= backend.on("native-playback-state", () => {
          queueMicrotask(() => { if (stopWaiting) recoverAssets(); });
        });
        return;
      }
      stopWaiting?.();
      stopWaiting = undefined;
      sessionStorage.setItem(key, "1");
      event?.preventDefault();
      reload();
    } catch { /* With no loop guard, leave the normal retry UI in charge. */ }
  }
  window.addEventListener("vite:preloadError", recoverAssets);
  return () => {
    window.removeEventListener("vite:preloadError", recoverAssets);
    stopWaiting?.();
    stopWaiting = undefined;
  };
}
