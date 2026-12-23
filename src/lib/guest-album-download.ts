/** A guest without "download on the server" has no library and no batch download: the host
    refuses the ownership preflight and the queue. Say what works instead of calling them.
    One track goes through the ordinary "Download to this device". */
export async function guestBatchDownload(
  tracks: readonly { id: string }[], saveToDevice: boolean,
  downloadTrack: (id: string) => unknown, notice: (text: string) => void,
) {
  if (!saveToDevice) notice("The host has not allowed guest downloads.");
  else if (tracks.length === 1) await downloadTrack(tracks[0].id);
  else if (tracks.length) notice("Download tracks one at a time from each track's menu.");
  return {
    status: "cancelled" as const,
    requestedCount: tracks.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [],
  };
}
