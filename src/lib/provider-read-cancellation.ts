import { randomUuid } from "./uuid";

export type ProviderReadCall = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

/** Owns cancellation only for reads issued by this UI instance. */
export class ProviderReadCancellation {
  private readonly active = new Set<string>();
  constructor(private readonly call: ProviderReadCall) {}

  async read<T>(command: string, args: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
    signal?.throwIfAborted();
    const requestId = randomUuid();
    this.active.add(requestId);
    const cancel = () => this.cancel(requestId);
    signal?.addEventListener("abort", cancel, { once: true });
    try {
      return await this.call(command, { ...args, requestId }) as T;
    } finally {
      signal?.removeEventListener("abort", cancel);
      this.active.delete(requestId);
    }
  }

  private cancel(requestId: string): void {
    if (this.active.delete(requestId)) void this.call("cancel_remote_read", { requestId }).catch(() => {});
  }

  cancelAll(): void {
    for (const requestId of this.active) this.cancel(requestId);
  }
}
