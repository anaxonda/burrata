import { transport, type TransportCapabilities, type TransportHandler } from "./transport";
export type { Transport, TransportCapabilities } from "./transport";
export { TauriTransport, setTransport, transport } from "./transport";

export const desktop = (): boolean => transport().capabilities().tauri;
export const capabilities = (): TransportCapabilities =>
  transport().capabilities();
export const call = <T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> => transport().call<T>(command, args);
export const listen = <T>(
  event: string,
  handler: TransportHandler<T>,
): Promise<() => void> => transport().listen<T>(event, handler);
export const playable = (url: string): string => transport().assetUrl(url);
/** Whether the active transport can run `command` (the web client omits desktop-only ones). */
export const supports = (command: string): boolean => transport().supports?.(command) ?? true;
