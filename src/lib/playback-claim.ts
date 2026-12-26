let claim: (() => void) | null = null;
let claims = 0;

/** The app's hook for playback taken over outside its own commands (an adopted session, another output). */
export function onPlaybackTakeover(handler: () => void): () => void {
  claim = handler;
  return () => { if (claim === handler) claim = null; };
}

/** Drops a Play that is still waiting: it must not replace what is about to be taken over. */
export function claimPlaybackTakeover(): void { claims++; claim?.(); }

/** Changes with every takeover, to tell whether one came while something was under way. */
export function playbackTakeovers(): number { return claims; }
