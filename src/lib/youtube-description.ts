import { ProviderReadCancellation, type ProviderReadCall } from "./provider-read-cancellation";

type Description = { kind: "available"; text: string } | { kind: "missing" | "timeout" | "unavailable" };
type Listener = (reply: Description) => void;
type Pending = { controller: AbortController; listeners: Set<Listener> };
const MAX_CACHE = 32;
const MAX_TEXT_BYTES = 16 * 1024;

export const validYoutubeDescriptionId = (value: string) => /^[A-Za-z0-9_-]{11}$/.test(value);

export function boundedDescription(value: unknown): string | null {
  return typeof value === "string" && value.length <= MAX_TEXT_BYTES && value.trim() &&
    new TextEncoder().encode(value).length <= MAX_TEXT_BYTES ? value : null;
}

export function existingYoutubeDescription(provenance: unknown): string | null {
  const fields = provenance as {
    youtubeDescription?: unknown;
    sourceMetadata?: { description?: unknown };
    remoteCatalog?: { description?: unknown };
  } | null | undefined;
  return boundedDescription(fields?.youtubeDescription) ?? boundedDescription(fields?.sourceMetadata?.description)
    ?? boundedDescription(fields?.remoteCatalog?.description);
}

function projectDescription(value: unknown): Description {
  if (typeof value === "object" && value !== null && "kind" in value) {
    if (value.kind === "available" && "text" in value) {
      const text = boundedDescription(value.text);
      if (text !== null) return { kind: "available", text };
    }
    if (value.kind === "missing" || value.kind === "timeout") return { kind: value.kind };
  }
  return { kind: "unavailable" };
}

/** Cache only exact-ID answers within one SearchPanel lifetime. */
export function youtubeDescriptionLookup(call: ProviderReadCall) {
  const reads = new ProviderReadCancellation(call);
  const cached = new Map<string, Description>();
  const pending = new Map<string, Pending>();

  return (id: string, listener: Listener): (() => void) => {
    const ready = cached.get(id);
    if (ready || !validYoutubeDescriptionId(id)) {
      listener(ready ?? { kind: "unavailable" });
      return () => {};
    }
    let request = pending.get(id);
    if (!request) {
      const started: Pending = { controller: new AbortController(), listeners: new Set() };
      request = started;
      pending.set(id, started);
      void reads.read("load_youtube_video_description", { videoId: id }, started.controller.signal)
        .then(projectDescription, (): Description => ({ kind: "unavailable" }))
        .then(reply => {
          if (pending.get(id) !== started) return;
          pending.delete(id);
          if (reply.kind === "available" || reply.kind === "missing") {
            if (cached.size >= MAX_CACHE) {
              const oldest = cached.keys().next();
              if (!oldest.done) cached.delete(oldest.value);
            }
            cached.set(id, reply);
          }
          for (const notify of started.listeners) notify(reply);
        });
    }
    const subscribed = request;
    subscribed.listeners.add(listener);
    return () => {
      subscribed.listeners.delete(listener);
      if (!subscribed.listeners.size && pending.get(id) === subscribed) {
        pending.delete(id);
        subscribed.controller.abort();
      }
    };
  };
}

export type YoutubeDescriptionLookup = ReturnType<typeof youtubeDescriptionLookup>;
