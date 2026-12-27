import { downloadToThisDevice, type ReadyDownload } from "./guest-store";
import type { HttpTransport, ZipRequest } from "./http-transport";

const songs = (count: number) => `${count} ${count === 1 ? "song" : "songs"}`;

/**
 * Several songs as one zip file: the server makes it while the page stays usable, and only the
 * finished file is handed over, like a single download. One at a time; apart from the single
 * downloads, so that saving one song does not end it.
 */
export class ZipDownload {
  /** What is going on, to show with "Cancel" while `running`. */
  hint = $state("");
  running = $state(false);
  /** The last one that failed, to offer again. */
  failure = $state.raw<{ request: ZipRequest; message: string } | null>(null);
  private job: AbortController | null = null;

  /** Something to show. */
  get shown(): boolean { return Boolean(this.hint || this.failure); }

  /** Stop the work, on the server too, and take away what is shown. */
  clear(): void {
    this.job?.abort();
    this.job = null;
    this.running = false;
    this.hint = "";
    this.failure = null;
  }

  async start(http: HttpTransport, request: ZipRequest, options: {
    safari?: boolean;
    doneHint?: () => string;
    /** What the shared hand-over left to do by a tap; shown like that of a single download. */
    onReady?: (ready: ReadyDownload) => void;
  } = {}): Promise<void> {
    this.clear();
    const job = this.job = new AbortController();
    const { signal } = job;
    const current = () => this.job === job;
    const leaving = (event: PageTransitionEvent) => { if (!event.persisted) this.clear(); };
    window.addEventListener("pagehide", leaving);
    this.running = true;
    const progress = (done: number) => { if (current()) this.hint = `Preparing the zip file: ${done} of ${songs(request.tracks.length)}`; };
    progress(0);
    try {
      let missing = "";
      const ready = await downloadToThisDevice(request.name, {
        sign: async () => {
          const made = await http.makeZip(request, progress, signal, options.safari);
          if (made.failed) missing = `The zip file is ready. ${made.failed} of ${songs(made.total)} could not be added; the list is in the file.`;
          return made;
        },
        // The link only exists once the file does.
        prepare: async () => {},
        signal,
      });
      if (!current()) return;
      this.hint = missing || (options.doneHint?.() ?? "");
      if (ready) options.onReady?.(ready);
    } catch (failure) {
      if (!current()) return;
      this.hint = "";
      this.failure = { request, message: failure instanceof Error ? failure.message : String(failure) };
    } finally {
      window.removeEventListener("pagehide", leaving);
      if (current()) { this.job = null; this.running = false; }
    }
  }
}
