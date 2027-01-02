import { SHARED_ONLY_TOOLS } from "./shared-tools";
import { trackStartupIpc } from "./startup-timing";

/** Tauri's supported global API, enabled by app.withGlobalTauri. */
declare global {
  interface Window {
    __TAURI__?: {
      core: {
        invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
        convertFileSrc(path: string, protocol?: string): string;
      };
      event: {
        listen<T>(
          event: string,
          handler: (event: { event: string; id: number; payload: T }) => void,
        ): Promise<() => void>;
        emit(event: string, payload?: unknown): Promise<void>;
      };
    };
  }
}

export type TransportEvent<T> = { event: string; id: number; payload: T };
export type TransportHandler<T> = (event: TransportEvent<T>) => void;

/** Features a transport can offer. UI hides Tauri-only features when false. */
export interface TransportCapabilities {
  /** Backed by the Tauri desktop/mobile shell (full command surface). */
  tauri: boolean;
  /** Native file/directory pickers (run Rust-side through commands). */
  fileDialogs: boolean;
  /** OS file drag-and-drop delivered as `import-file-drop` events. */
  fileDrop: boolean;
  /** Local file paths can be turned into loadable URLs via assetUrl(). */
  assetUrls: boolean;
  /** Window / UI bridge integration (desktop-only automation surface). */
  uiBridge: boolean;
  /** Served to a browser by the daemon (HTTP transport). */
  web?: boolean;
  /** The browser session is a guest: server writes are refused and personal data stays in this browser. */
  guest?: boolean;
  /** The app's own embedded session (the Android shell's WebView on its own daemon): local-only tools may run. */
  embedded?: boolean;
  /** The Settings page can pair with a Burrata server (the desktop app, local or remote mode). */
  remoteServer?: boolean;
  /** Audio plays in this browser (HTMLAudioElement), not on the daemon or a native engine. */
  webPlayback?: boolean;
  /** The browser’s host has a native playback engine. */
  hostPlaybackEngine?: boolean;
  /** The page itself decodes the audio (a browser player), not the server's or the app's engine. */
  browserAudio?: boolean;
}

export interface Transport {
  call<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  listen<T>(event: string, handler: TransportHandler<T>): Promise<() => void>;
  /** Turn a local path into a URL the webview can load. */
  assetUrl(path: string): string;
  capabilities(): TransportCapabilities;
  /** Whether `command` can run on this transport (absent: everything can). */
  supports?(command: string): boolean;
  /** Whether this session may use the named server tool, when known. */
  allows?(tool: string): boolean;
  /** A positive tool advertisement is required for some owner-only controls. */
  advertises?(tool: string): boolean;
}

/** Adapter over window.__TAURI__; reads the global lazily on every use. */
export class TauriTransport implements Transport {
  capabilities(): TransportCapabilities {
    const tauri = Boolean(window.__TAURI__);
    return {
      tauri,
      fileDialogs: tauri,
      fileDrop: tauri && Boolean(window.__TAURI__?.event?.listen),
      assetUrls: tauri,
      uiBridge: tauri,
      remoteServer: tauri,
    };
  }
  async call<T>(
    command: string,
    args: Record<string, unknown> = {},
  ): Promise<T> {
    if (!window.__TAURI__)
      throw new Error(
        "Open Burrata as a desktop application to access providers and your library.",
      );
    if (SHARED_ONLY_TOOLS.has(command))
      return trackStartupIpc(command, window.__TAURI__.core.invoke<T>("call_shared_tool", { name: command, arguments: args }));
    return trackStartupIpc(command, window.__TAURI__.core.invoke<T>(command, args));
  }
  async listen<T>(
    event: string,
    handler: TransportHandler<T>,
  ): Promise<() => void> {
    if (!window.__TAURI__)
      throw new Error("Desktop event connection is unavailable.");
    return window.__TAURI__.event.listen<T>(event, handler);
  }
  assetUrl(path: string): string {
    if (/^(https?:|blob:|data:|asset:)/.test(path)) return path;
    if (!window.__TAURI__)
      throw new Error("Local playback requires the desktop application.");
    return window.__TAURI__.core.convertFileSrc(path);
  }
}

let active: Transport = new TauriTransport();
export const transport = (): Transport => active;
/** Replace the active transport (tests, future HTTP transport). */
export function setTransport(next: Transport): void {
  active = next;
}
