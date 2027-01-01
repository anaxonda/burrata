/**
 * Desktop "remote mode": the app's UI runs against a paired Burrata daemon.
 *
 * Tauri IPC -> Rust `burrata_remote` client (pinned TLS, token from the OS
 * keyring) -> daemon. The UI code is the web client's: `HttpTransport` and its
 * command table (`http-commands.ts`), with `fetch` and `EventSource` replaced
 * by the shims below so the webview never talks to the daemon (or sees its
 * token) itself. Audio is played by the native engine (`native-audio.ts`).
 */
import { HttpTransport, WebCallError, type HttpTransportOptions } from "./http-transport";
import { NativeAudioHub, type NativeAudioBridge } from "./native-audio";
import { setTransport, type TransportCapabilities } from "./transport";
import { webDevice } from "./web-device.svelte";
import { installWebPlayer, type WebPlayer } from "./web-player";

export interface RemoteStatus {
  paired: boolean;
  enabled: boolean;
  address?: string;
  fingerprint?: string;
  name?: string;
  tier?: string;
  deviceId?: string;
}

export interface PairingPayload {
  addresses: string[];
  code: string;
  fingerprint: string | null;
}

/** `fetch` for daemon paths, carried over Tauri IPC (`remote_http`). */
export function tauriFetch(bridge: NativeAudioBridge, base: string): typeof fetch {
  return async (input, init) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    if (!url.startsWith(base)) throw new TypeError("Only the connected Burrata server can be reached.");
    const method = (init?.method ?? "GET").toUpperCase();
    const body = typeof init?.body === "string" ? init.body : undefined;
    let reply: { status: number; headers: [string, string][]; body: string };
    try {
      reply = await bridge.invoke("remote_http", { method, path: url.slice(base.length), body: body ?? null });
    } catch (failure) {
      throw new Error(typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "The Burrata server cannot be reached.");
    }
    const empty = method === "HEAD" || [101, 204, 205, 304].includes(reply.status);
    return new Response(empty ? null : reply.body, { status: reply.status, headers: reply.headers });
  };
}

/** `EventSource` for `/v1/events`, fed by the Rust SSE client. */
export function tauriEventSource(bridge: NativeAudioBridge, base: string): typeof EventSource {
  let nextId = 1;
  class TauriEventSource {
    static readonly CONNECTING = 0;
    static readonly OPEN = 1;
    static readonly CLOSED = 2;
    readyState = 0;
    onmessage: ((event: MessageEvent<string>) => void) | null = null;
    onerror: ((event: Event) => void) | null = null;
    onopen: ((event: Event) => void) | null = null;
    private readonly streamId = nextId++;
    private stop: (() => void) | null = null;

    constructor(url: string) {
      const query = new URL(url.startsWith(base) ? url.slice(base.length) : url, "http://x").searchParams;
      void this.open(query.get("names") ?? "", query.has("since") ? Number(query.get("since")) : null);
    }

    private async open(names: string, since: number | null): Promise<void> {
      try {
        const unlisten = await bridge.listen<{ streamId: number; data?: string; id?: string | null; closed?: boolean }>("remote-sse", ({ payload }) => {
          if (payload.streamId !== this.streamId || this.readyState === 2) return;
          if (payload.closed) return this.fail();
          this.onmessage?.(new MessageEvent("message", { data: payload.data ?? "", lastEventId: payload.id ?? "" }));
        });
        this.stop = unlisten;
        if (this.readyState === 2) return unlisten();
        await bridge.invoke("remote_events_open", { streamId: this.streamId, names, since });
        if (this.readyState === 0) {
          this.readyState = 1;
          this.onopen?.(new Event("open"));
        }
      } catch {
        this.fail();
      }
    }

    private fail(): void {
      if (this.readyState === 2) return;
      this.close();
      this.onerror?.(new Event("error"));
    }

    close(): void {
      this.readyState = 2;
      this.stop?.();
      this.stop = null;
      void bridge.invoke("remote_events_close", { streamId: this.streamId }).catch(() => undefined);
    }
  }
  return TauriEventSource as unknown as typeof EventSource;
}

/** The web client's transport, with the Settings page's `remote_*` commands answered by the app. */
export class RemoteDesktopTransport extends HttpTransport {
  private advertisedTools = new Set<string>();

  constructor(
    private readonly bridge: NativeAudioBridge,
    proxyBase: string,
    options: HttpTransportOptions,
    private readonly currentAudio: () => { generationId: number | null; paused: boolean } | null = () => null,
  ) {
    super({ ...options, base: proxyBase });
  }

  override capabilities(): TransportCapabilities {
    return { ...super.capabilities(), remoteServer: true };
  }

  setAdvertisedTools(tools: readonly { name: string }[]) {
    this.advertisedTools = new Set(tools.map(tool => tool.name));
  }

  override advertises(tool: string): boolean {
    return this.advertisedTools.has(tool) || super.advertises(tool);
  }

  override async call<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
    // The desktop's local "audio element" is a native decoder. When the
    // listener selects server speakers, leave all three tools on the server.
    if (this.capabilities().browserAudio) {
      if (command === "get_output_delay" || command === "set_output_delay") {
        return this.bridge.invoke<T>("call_shared_tool", { name: command, arguments: args });
      }
      if (command === "measure_output_delay") {
        const audio = this.currentAudio();
        if (audio?.generationId == null) throw Error("Load a track first");
        if (args.method === "music" && audio.paused) throw Error("Play some music, then measure");
        const generation = audio.generationId;
        const result = await this.bridge.invoke<T>("remote_audio_control", {
          action: args.method === "music" ? "measure_music" : "measure_signal", generation,
        });
        if (this.currentAudio()?.generationId !== generation || !this.capabilities().browserAudio) throw Error("Playback changed during measurement");
        return result;
      }
    }
    if (command.startsWith("remote_")) {
      try {
        return await this.bridge.invoke<T>(command, args);
      } catch (failure) {
        throw new WebCallError(typeof failure === "string" ? failure : failure instanceof Error ? failure.message : "Failed.", "FAILED");
      }
    }
    return super.call<T>(command, args);
  }

  /** Artwork loads through the loopback proxy, which adds the device token. */
  override async signArtwork(key: string): Promise<string | null> {
    return /^(data:|blob:|https:)/.test(key) ? key : this.assetUrl(key);
  }
}

export interface RemoteDesktop {
  http: RemoteDesktopTransport;
  player: WebPlayer;
  hub: NativeAudioHub;
}

/**
 * Switch the UI to the paired server. Throws (with a readable message) when
 * the server cannot be reached or no longer accepts this device; nothing is
 * installed in that case.
 */
export async function startRemoteDesktop(bridge: NativeAudioBridge, onRevoked: () => void): Promise<RemoteDesktop> {
  const base = await bridge.invoke<string>("remote_proxy_base");
  const fetchImpl = tauriFetch(bridge, base);
  const options: HttpTransportOptions = {
    fetch: fetchImpl,
    EventSource: tauriEventSource(bridge, base),
    onUnauthorized: onRevoked,
    openWindow: (url) => void bridge.invoke("open_external_url", { url }).catch(() => undefined),
  };
  const hub = new NativeAudioHub(bridge, base);
  const http = new RemoteDesktopTransport(bridge, base, options, () => hub.active);
  // Fails fast (and readably) when the server is offline or the pin no longer matches.
  const capabilities = await http.callTool<{ tools?: { name: string }[] }>("get_capabilities");
  if (Array.isArray(capabilities?.tools)) http.setAdvertisedTools(capabilities.tools);
  await hub.start();
  setTransport(http);
  const player = await installWebPlayer(http, { guest: false, createAudio: hub.createAudio, preferAac: false, deviceName: "Burrata desktop", fetch: fetchImpl, onSaveError: (message) => { webDevice.error = message; } });
  return { http, player, hub };
}
