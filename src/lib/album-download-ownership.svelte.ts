import { partitionAlbumDownload } from "./local-ownership";
import type { Track } from "./types";

type Invoke = Parameters<typeof partitionAlbumDownload>[0];

export function createAlbumDownloadOwnership(call: Invoke) {
  let skip = $state<{ count: number | null; download: () => Promise<void> } | null>(null);
  let busy = $state(false);
  let error = $state("");

  return {
    get skip() { return skip; },
    get busy() { return busy; },
    get error() { return error; },
    dismiss() { skip = null; error = ""; },
    async run<T extends { status: string }>(
      tracks: Track[], queue: (tracks: Track[]) => Promise<T>,
      receipt: (status: "busy" | "completed" | "failed") => T,
    ): Promise<T> {
      if (busy) return receipt("busy");
      busy = true;
      skip = null;
      error = "";

      function offer(items: Track[], count: number | null) {
        skip = {
          count,
          async download() {
            if (busy) return;
            busy = true;
            try {
              const result = await queue(items);
              if (["busy", "failed", "empty"].includes(result.status)) {
                error = "Could not start the album download. Try again when downloads are idle.";
                return;
              }
              skip = null;
              error = "";
            } catch (failure) {
              error = failure instanceof Error ? failure.message : String(failure);
            } finally {
              busy = false;
            }
          },
        };
      }

      try {
        let partition;
        try {
          partition = await partitionAlbumDownload(call, tracks);
        } catch {
          error = "Could not check which tracks you own.";
          offer(tracks, null);
          return receipt("failed");
        }
        if (partition.owned.length) offer(partition.owned, partition.owned.length);
        return partition.remaining.length ? await queue(partition.remaining) : receipt("completed");
      } finally {
        busy = false;
      }
    },
  };
}
