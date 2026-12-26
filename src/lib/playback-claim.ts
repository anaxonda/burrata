let claim: (() => void) | null = null;

/** The app's hook for playback taken over outside its own commands (an adopted session, another output). */
export function onPlaybackTakeover(handler: () => void): () => void {
  claim = handler;
  return () => { if (claim === handler) claim = null; };
}

/** Drops a Play that is still waiting: it must not replace what is about to be taken over. */
export function claimPlaybackTakeover(): void { claim?.(); }
