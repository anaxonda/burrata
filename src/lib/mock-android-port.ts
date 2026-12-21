import type { AndroidPort } from "./android-bridge";

/** Test double for the WebView listener, including its immediate acknowledgement. */
export function mockAndroidPort(methods: Record<string, (...args: any[]) => unknown>): AndroidPort {
  return {
    postMessage(raw) {
      const { id, method, args } = JSON.parse(raw);
      const result = methods[method](...args) ?? true;
      this.onmessage?.({ data: JSON.stringify({ id, result }) });
    },
  };
}
