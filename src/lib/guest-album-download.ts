/** A guest without "download on the server" has no library and no batch download: the host
    refuses the ownership preflight and the queue. Their songs come to their own device: one
    through the ordinary "Download to this device", several as one zip file. */
export async function guestBatchDownload<T extends { id: string }>(
  tracks: readonly T[], saveToDevice: boolean,
  downloadTrack: (id: string) => unknown, downloadZip: ((tracks: readonly T[]) => unknown) | undefined,
  notice: (text: string) => void,
) {
  if (!saveToDevice) notice("The host has not allowed guest downloads.");
  else if (tracks.length === 1) await downloadTrack(tracks[0].id);
  else if (tracks.length && downloadZip) void downloadZip(tracks);
  else if (tracks.length) notice("Several songs cannot be downloaded in this app.");
  return {
    status: "cancelled" as const,
    requestedCount: tracks.length, completedCount: 0, queuedJobs: [], skipped: [], failed: [],
  };
}
