const messages = {
  SPOTIFY_RATE_LIMITED: "Spotify is limiting song lookups. Try again later.",
  SPOTIFY_GUEST_LIMIT: "The guest limit for Spotify song lookups was reached. Try again in a moment.",
  SPOTIFY_LOOKUP_TIMEOUT: "Spotify took too long to return song details. Try again in a moment.",
  SPOTIFY_LOOKUP_UNAVAILABLE: "Spotify song details are unavailable right now. Try again later.",
  SPOTIFY_TRACK_UNAVAILABLE: "Spotify could not find details for this song. Choose another song.",
} as const;

export function spotifyPlaybackMessage(code: string | null | undefined): string | undefined {
  return code && Object.prototype.hasOwnProperty.call(messages, code)
    ? messages[code as keyof typeof messages]
    : undefined;
}

export function isSpotifyPlaybackMessage(message: string | null | undefined): boolean {
  return Object.values<string>(messages).some(text => text === message);
}

export function isRetryableSpotifyPlaybackMessage(message: string | null | undefined): boolean {
  return message !== messages.SPOTIFY_TRACK_UNAVAILABLE && isSpotifyPlaybackMessage(message);
}
