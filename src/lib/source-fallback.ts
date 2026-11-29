export type StreamingProvider = "monochrome" | "youtube" | "soundcloud";
export function streamingProviderOrder(primary: StreamingProvider, enabled: boolean, configured: string[]): StreamingProvider[] {
  const allowed = ["monochrome", "youtube", "soundcloud"];
  return [primary, ...(enabled ? configured : [])].filter((id, index, all) => allowed.includes(id) && all.indexOf(id) === index) as StreamingProvider[];
}

export const defaultDownloadFallbackSources = ["monochrome", "slskd", "youtube", "soundcloud", "bandcamp"] as const;
export type DownloadProvider = typeof defaultDownloadFallbackSources[number];

export function isDownloadProvider(value: unknown): value is DownloadProvider {
  return defaultDownloadFallbackSources.some(provider => provider === value);
}

export function downloadProviderOrder(primary: string, enabled: boolean, configured: readonly string[]): DownloadProvider[] {
  return [primary, ...(enabled ? configured : [])].filter((id, index, all): id is DownloadProvider =>
    isDownloadProvider(id) && all.indexOf(id) === index);
}
