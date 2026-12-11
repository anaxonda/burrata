import { downloadToThisDevice } from "./guest-store";
import type { HttpTransport } from "./http-transport";
import type { SavedClientSession } from "./playback-backend";
import type { WebPlayer } from "./web-player";

/**
 * What the browser (or desktop remote mode) offers about "this device": downloading a track to it, picking
 * the playback output, and continuing another device's session. The shell reads this; it does not draw an
 * overlay of its own. Null in the plain desktop app.
 */
class WebDevice {
  active = $state<{ player: WebPlayer; http: HttpTransport; guest: boolean } | null>(null);
  /** Another device's saved session this device can take over, or null. */
  other = $state<SavedClientSession | null>(null);
  /** The last failed action, for the shell to show once. */
  error = $state("");
  private stop: (() => void) | null = null;

  attach(player: WebPlayer, http: HttpTransport, guest: boolean): void {
    this.stop?.();
    this.active = { player, http, guest };
    const refresh = () => { if (!document.hidden) void this.refreshOther(); };
    void this.refreshOther();
    document.addEventListener("visibilitychange", refresh);
    const timer = setInterval(refresh, 15_000);
    this.stop = () => { document.removeEventListener("visibilitychange", refresh); clearInterval(timer); };
  }

  detach(): void {
    this.stop?.();
    this.stop = null;
    this.active = null;
    this.other = null;
  }

  private async refreshOther(): Promise<void> {
    const active = this.active;
    if (!active) return;
    try {
      const other = await active.player.otherSession();
      if (this.active === active) this.other = other;
    } catch { /* an offer that cannot be read is no offer */ }
  }

  async continueHere(): Promise<void> {
    const active = this.active, other = this.other;
    if (!active || !other) return;
    this.error = "";
    try {
      await active.player.continueHere(other);
      this.other = null;
    } catch (failure) {
      this.error = failure instanceof Error ? failure.message : String(failure);
    }
  }

  async downloadTrack(trackId: string): Promise<void> {
    const active = this.active;
    if (!active) return;
    this.error = "";
    try {
      await downloadToThisDevice(trackId, { sign: (id) => active.http.signStream(id) });
    } catch (failure) {
      this.error = failure instanceof Error ? failure.message : String(failure);
    }
  }
}

export const webDevice = new WebDevice();
