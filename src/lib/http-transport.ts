import { supportsOnWeb, toolFor } from "./http-commands";
import type { Transport, TransportCapabilities, TransportEvent, TransportHandler } from "./transport";

/** Header every browser POST carries; a cross-site form cannot set it. */
export const CSRF_HEADER = "X-Burrata-Request";

export class WebCallError extends Error {
  constructor(
    message: string,
    readonly code: string,
    readonly status = 200,
  ) {
    super(message);
    this.name = "WebCallError";
  }
}

export interface HttpTransportOptions {
  /** Origin of the daemon; "" (default) means same origin as the page. */
  base?: string;
  fetch?: typeof fetch;
  EventSource?: typeof EventSource;
  /** Called when the daemon answers 401 (the cookie session ended). */
  onUnauthorized?: () => void;
  /** Called when the server dropped events for this stream: refetch state. */
  onLagged?: (event: string) => void;
  /** Delay before re-opening a closed event stream. */
  reconnectDelayMs?: number;
  guest?: boolean;
  /** Opens a web link (default: `window.open` with noopener). */
  openWindow?: (url: string) => void;
}

/** A Tauri `Option` and an absent JSON property mean the same: drop top-level nulls. */
export function withoutNulls(args: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(args).filter(([, value]) => value !== null && value !== undefined));
}

interface Envelope {
  isError?: boolean;
  structuredContent?: {
    result?: unknown;
    error?: { code?: string; message?: string };
  };
  error?: { code?: string; message?: string };
}

/** `Transport` over the daemon's HTTP API: POST /v1/call + /v1/events (SSE). */
export class HttpTransport implements Transport {
  private readonly base: string;
  private readonly fetchImpl: typeof fetch;
  private readonly sourceImpl: typeof EventSource | undefined;
  private guest: boolean;

  constructor(private readonly options: HttpTransportOptions = {}) {
    this.base = (options.base ?? "").replace(/\/$/, "");
    this.fetchImpl = options.fetch ?? ((...args) => fetch(...args));
    this.sourceImpl = options.EventSource ?? (typeof EventSource === "undefined" ? undefined : EventSource);
    this.guest = options.guest ?? false;
  }

  setGuest(guest: boolean): void {
    this.guest = guest;
  }

  capabilities(): TransportCapabilities {
    return {
      tauri: false,
      fileDialogs: false,
      fileDrop: false,
      assetUrls: true,
      uiBridge: false,
      web: true,
      guest: this.guest,
    };
  }

  supports(command: string): boolean {
    return supportsOnWeb(command);
  }

  async call<T>(command: string, args: Record<string, unknown> = {}): Promise<T> {
    if (command === "open_external_url") {
      // Opened by the browser itself, never by the server. Only web links.
      const url = String(args.url ?? "");
      if (!/^https?:\/\//i.test(url)) throw new WebCallError("Only http and https links can be opened.", "INVALID_ARGUMENT");
      (this.options.openWindow ?? ((target: string) => window.open(target, "_blank", "noopener,noreferrer")))(url);
      return undefined as T;
    }
    const mapping = toolFor(command);
    if (!mapping) {
      throw new WebCallError(
        `${command} is only available in the Burrata desktop app.`,
        "UNSUPPORTED_ON_WEB",
      );
    }
    const response = await this.fetchImpl(`${this.base}/v1/call`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
      body: JSON.stringify({ name: mapping.tool, arguments: withoutNulls(mapping.args ? mapping.args(args) : args) }),
    });
    if (response.status === 401) this.options.onUnauthorized?.();
    let body: Envelope | null = null;
    try {
      body = (await response.json()) as Envelope;
    } catch {
      /* non-JSON error page */
    }
    if (!response.ok || !body || body.isError) {
      const error = body?.structuredContent?.error ?? body?.error;
      throw new WebCallError(
        error?.message ?? `The Burrata server answered HTTP ${response.status}.`,
        error?.code ?? "FAILED",
        response.status,
      );
    }
    const result = body.structuredContent?.result;
    return (mapping.result ? mapping.result(result) : result) as T;
  }

  async listen<T>(event: string, handler: TransportHandler<T>): Promise<() => void> {
    const Source = this.sourceImpl;
    if (!Source) throw new Error("This browser cannot receive Burrata events.");
    let lastSeq: number | null = null;
    let source: EventSource | null = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let stopped = false;
    const url = () => {
      const query = new URLSearchParams({ names: event });
      // EventSource resends Last-Event-ID itself on its own reconnects; a
      // stream we re-open after a hard close resumes with `since`.
      if (lastSeq !== null) query.set("since", String(lastSeq));
      return `${this.base}/v1/events?${query}`;
    };
    const open = () => {
      if (stopped) return;
      const current = new Source(url(), { withCredentials: true });
      source = current;
      current.onmessage = (message: MessageEvent<string>) => {
        let parsed: { seq?: number; name?: string; payload?: T };
        try {
          parsed = JSON.parse(message.data);
        } catch {
          return;
        }
        if (parsed.name === "lagged") {
          // Events were dropped for a slow reader: the UI must refetch.
          this.options.onLagged?.(event);
          return;
        }
        if (typeof parsed.seq === "number") lastSeq = parsed.seq;
        if (parsed.name !== event) return;
        const wrapped: TransportEvent<T> = { event, id: parsed.seq ?? 0, payload: parsed.payload as T };
        handler(wrapped);
      };
      current.onerror = () => {
        // CLOSED means the browser gave up (for example a 401); CONNECTING
        // means it is retrying with Last-Event-ID on its own.
        if (current.readyState === 2 && !stopped) {
          current.close();
          timer = setTimeout(open, this.options.reconnectDelayMs ?? 2000);
        }
      };
    };
    open();
    return () => {
      stopped = true;
      if (timer) clearTimeout(timer);
      source?.close();
    };
  }

  /**
   * A URL an `<img>` can load. Data and blob URLs pass through, as do remote
   * https artwork URLs (the page CSP allows them); anything else is treated
   * as an artwork cache key and served by the daemon's read-scoped
   * `/v1/assets/artwork` route, which only ever reads the artwork cache.
   */
  assetUrl(keyOrUrl: string): string {
    if (/^(data:|blob:|https:)/.test(keyOrUrl)) return keyOrUrl;
    return `${this.base}/v1/assets/artwork?key=${encodeURIComponent(keyOrUrl)}`;
  }
}

/** The browser session as the daemon reports it. */
export interface WebSession {
  role: "owner" | "guest";
  name: string;
  tier: string;
  remoteManage: boolean;
}

export interface WebStatus {
  ui: boolean;
  guestOpen: boolean;
  secure: boolean;
}

export async function fetchSession(base = "", fetchImpl: typeof fetch = (...a) => fetch(...a)): Promise<WebSession | null> {
  const response = await fetchImpl(`${base}/v1/web/session`, { credentials: "same-origin" });
  return response.ok ? ((await response.json()) as WebSession) : null;
}

export async function fetchStatus(base = "", fetchImpl: typeof fetch = (...a) => fetch(...a)): Promise<WebStatus> {
  const response = await fetchImpl(`${base}/v1/web/status`, { credentials: "same-origin" });
  return (await response.json()) as WebStatus;
}

/** Redeem a pairing/guest code (or join as a guest when the network is open). */
export async function pairBrowser(
  input: { code?: string; guest?: boolean; name?: string },
  base = "",
  fetchImpl: typeof fetch = (...a) => fetch(...a),
): Promise<WebSession> {
  const response = await fetchImpl(`${base}/v1/web/pair`, {
    method: "POST",
    credentials: "same-origin",
    headers: { "Content-Type": "application/json", [CSRF_HEADER]: "1" },
    body: JSON.stringify(input),
  });
  const body = await response.json().catch(() => null);
  if (!response.ok) {
    throw new WebCallError(body?.error?.message ?? "Pairing failed.", body?.error?.code ?? "FAILED", response.status);
  }
  return body as WebSession;
}

export async function logoutBrowser(base = "", fetchImpl: typeof fetch = (...a) => fetch(...a)): Promise<void> {
  await fetchImpl(`${base}/v1/web/logout`, {
    method: "POST",
    credentials: "same-origin",
    headers: { [CSRF_HEADER]: "1" },
  });
}
