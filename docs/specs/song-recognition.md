# Song recognition (radio and long recordings)

Status: partly implemented (set detection on non-native clients). The rest is the target.

## One pipeline

"Recognize what is playing" is the same on every client:

1. Take the playing item's source: a radio station stream, or the track's resolved source (local file or provider stream) at the current position.
2. The host fetches a ~12 s excerpt with ffmpeg through the existing resolver, destination policy and ffmpeg limits (`/v1/stream` machinery). Local files are read directly. The client never fetches or uploads audio.
3. SongRec runs on the excerpt behind the single SongRec gate.
4. Type-specific post-processing: radio records now-playing and station history (cooldowns and the automatic-recognition setting apply); a long recording records a source-absolute detection in the per-resource detection cache (enabled flag and retention apply) and returns the same view the chapter/segment UI reads.

Triggers (client side, unchanged): track start, seek, periodic while playing a long recording, chapter boundaries; stale results are dropped when generation, seek serial or track change.

## Root cause of "no detection on Android"

The Android app runs the native engine in-process and identification itself works (`identify_playing_track` returned a match on a 2 h YouTube mix). `detect_playing_track_segment` returned an empty view because the engine recorded the observation under a key derived from the live candidate (duration 7820 s), while the web client's enable/read calls used the key derived from the saved track (duration 7821 s). The desktop avoids this through `LocalPlaybackGuard::playing_detection_key`; no other host had that guard. Fix: `playing_key` asks the host's own engine (`PlaybackService::playing_detection_key`) for the live key whenever the call names the playing generation and seek serial, so get/set/detect agree on every host with an engine.

## Chosen design

Engine hosts (desktop, daemon speakers, Android in-process engine) keep recognizing the engine's own playback, now with the live key. A browser that decodes audio itself has no engine playing the item, so it passes `position` and the host reads the slice from the source. Both end in the same recognizer, detection cache and view.

## Implemented now

- `detect_playing_track_segment` takes an optional `position`. With it the host calls `SourceSliceHost::capture_slice` (daemon: `stream::capture_slice`) for the 12 s before `position`, recognizes it and records the detection at the source-absolute time (chapter start added). Without it the host listens to its own engine's PCM tap (desktop).
- The browser/Android client sends `position` whenever its transport plays in the page (`webPlayback`).
- Detection never plays audio on the host's speakers.

## Not yet done

- The desktop still uses the PCM tap for detection and for radio. Concrete reasons it cannot be removed yet: the desktop app has no `SourceSliceHost` (the resolver and stream policy live in the daemon crate), and web-view playback (sources played inside an app window with no refetchable URL) has no stream to re-read. Moving the slice reader into a shared crate and giving the desktop context a host removes the first; the second remains tap/capture only.
- Radio uses `identify_radio_station`, which fetches a station excerpt itself; it should call the same excerpt function.
- A phone without a bundled `songrec` cannot recognize standalone (see docs/one-path.md); remote mode uses the server's SongRec.
