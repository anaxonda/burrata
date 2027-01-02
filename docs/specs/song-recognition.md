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

## Radio: when the engine listens

`radio_checks.rs` is the one plan for a playing station; song detection and timed lyrics share each answer.

- Settings: `radioCheckSeconds` (8, 15 or 30; default 30) is the interval while the song is unknown or due to end. `recognitionPauseMinutes` (1, 5, 15 or 30; default 5) is the pause after a refusal. They are read before every look, so a change needs no restart of the station.
- One sample per check: 3 s, 6 s after a miss, and 12 s after the second one at 30 s. The first two misses are tried again after 10 s at most (8 s at the fastest choice). Automatic checks are never closer than 8 s, and a longer choice never sends more requests than a shorter one. The permission is read again right before each request.
- A match with a known length: one confirmation halfway (not when the station names its songs), then a check 4 s after the expected end. The length comes only from the catalog entry the match names (ISRC at Deezer, then the Apple song id), never from a search by name.
- The station's own report is asked for in a task of its own and released when its sound is heard; it never holds up a recognition. Only the very first one is waited for, 8 s at most.
- Without a length: every 60 s (30 s with the faster choices), or 90 s when the station names its songs. A station with its own running countdown is not fingerprinted for detection.
- After five misses every choice listens every 30 s, until the station's title changes or a song matches. A changed title triggers a check 4 s later with the faster choices.
- A plain match never replaces the station's own remix or version.

### One identity per airing

The first name and first available cover stay on screen for the airing. Station tags and matches can fill in missing album details and recording IDs. For this decision only, ignore punctuation, guest credits such as “feat.” and “w/”, and LP, Album, Single or Original Version labels. Treat R.E.M. and REM as equivalent, and match B. B. King with both B.B. King and B B King. Preserve word boundaries and musical symbols such as the sharp in C# major. Keep distinct performances, mixes and conflicting recording IDs separate. Playback matching and likes keep their existing rules. A song that returns after another song starts a new occurrence. Existing history stays unchanged.

A fresh station title clears the previous song clock and cached audio evidence. Compare the **start of the captured sample** with the time the station report’s decoder edge was heard, even if either answer came late. Check the outgoing song by both its displayed name and its fingerprint name when recognition omitted a mix qualifier. Conflicting recording IDs or different explicit versions still rule out a match. If the sample starts before that edge or less than six seconds after it and matches the outgoing song, ignore it and use the existing miss window. With lyrics open, retry after the eight-second minimum spacing, subject to any service pause. It supplies no cover, position or history entry. A later sample starting outside that overlap can correct an early tag. Repeated copies of the contradicted tag stay suppressed until the audio agrees or the station changes its report. Once the new song is confirmed, ignore further matches of the outgoing song for the rest of the 45-second evidence window from the tag. A gap, pause or reconnect discards the overlap check.

The 30 s default trades some coverage for fewer requests. In a simulated first hour of continuous misses on an untagged station, it sends 122 requests instead of about 216 with repeated groups of three. With immediate answers it checks at 53 s and 83 s. In the simulation it misses a ten-second passage starting at 58 s. The earlier schedule recognizes it at 63 s. We accept that gap to reduce traffic during long stretches of talk or unidentified music.

Three answers are kept apart: **no match** (a normal answer; counts as a miss), **refusal** (HTTP 429) and **technical failure** (no network, no recognizer, timeout; tried again after 30 s). Only a refusal starts the process-wide pause for automatic checks: the chosen minutes, or longer if `Retry-After` says so, at most 30 minutes. During the pause a manual identification sends at most one request. Its answer cannot end or shorten the pause. Outside the pause native playback can try up to three samples after clean misses. The pause has one deadline, in `recognition_pause.rs`, which is read before every look. It does not keep a song's name on screen: that goes 15 s after the next check was due or the song should have ended.

`burrata-recognize` reports a refusal with exit code 75 and `{"error":"rateLimited","retryAfter":…}` on standard output. For the plain `songrec` program its standard error is searched for the status; the text is not logged.

## Radio lyrics in time

Setting `radioLyricsTiming` (off by default); needs radio recognition.

- `radio_song_clock.rs` keeps the song position on the engine's clock of played samples: anchor + elapsed × speed. The radio delay is already in that clock; the client subtracts output delay from stream time before converting it to song time for highlighting, the next-line preview, line alignment and the end check.
- Speed is 1 until two recognitions at least 25 s apart give one between 0.995 and 1.031 (stations were measured between 1.000 and 1.018; 3 % is known to be used). A second stretch with the same speed confirms it; then the longest consistent baseline is used. The per-match time skew is not used: it is too noisy.
- Corrections glide over 5 s. A place more than 0.7 s off (or, before the speed is known, outside the speed range) is a doubt: the lyrics go on as before and the engine asks again after 9 s, but not during a refusal pause. If the second answer fits the old place, the doubt was a wrong chorus; if it fits the new one, the station jumped and the lyrics follow; if it fits neither, the timing stops until two answers fit together.
- Another recording clears position, length and expected end first, also when its match has no position. Recordings are told apart by the recognizer's identifiers and length, not by the title: two versions of a song are two clocks. Past the recording's end no line is current.
- While timed lyrics are on a screen, the client repeats `get_live_playback_estimates {lyrics: true}`; the engine then listens after 27 s, 54 s and every 40 s. Without that call for 30 s it stops.
- The playback snapshot carries `radioLyrics`: artist, title, `shazamId`, `isrc`, length and `clock` (null while the position is unknown). It is absent when the song on screen is not the recognized one. The clock ends at a pause, a gap, a reconnect and a change of station or song.
- Recognized recordings and ordinary songs use the same LRCLIB artist, title, version and length checks (within two seconds). An exact plain result permits one artist-and-title search for a valid synced alternative. The search skips empty or malformed candidates. If the search runs out of time, the plain text stays, including when embedding lyrics within the six-second download lookup budget. A synced hit needs no further search. Chosen, saved and local lyrics keep priority.
- A plain result loaded with a known recording and length counts as a completed lookup. A newly identified recording or length can still trigger an upgrade.
- Earlier, Later and Set timing from a line apply only to the current radio play. They ignore saved shifts and reset on a song change, station change or stop. There is no seeking by line on radio.
- A browser that plays the station itself has no such clock: see below.

## Songs without lyrics

Order, for the lyrics that are open:

1. The names as written. If that has not found words after 300 ms, their other spellings are asked beside it (`lyrics_forms.rs`). If still nothing, a typing mistake is allowed for: same performer, length within 2 s, title one or two letters off.
2. YouTube Music.
3. Words from another performer's recording are offered as a labelled one-tap choice without times. They are never shown on their own.
4. Shazam, only with `radioLyricsTiming` on ("Use Shazam for lyrics"): the song playing natively, not paused, once per file; result and miss are saved. By itself only when the title or performer looks wrong, otherwise "Identify with Shazam" in the lyrics menu. A recognized song that fits neither title nor performer is only offered. Times only from a record of this song's length. It changes no tags or history.
5. AI matching, only when it is set up and on: last. It first picks among records already found; only if none fits does it propose search words. It never writes words. The same performer's words are shown (timed only within 2 s of the length; plain words more than 20 % off in length are a choice). Another performer's record is always a choice. A title that is only a track number is never asked about. At most 100 questions a day; answers are saved. Measured with GPT-6.2 Sol at low reasoning (113 songs, 201 calls, 0.28 USD). GPT-6 Luna, about 20 times cheaper, is not measured.

The first answer of `get_lyrics` never waits for 4 or 5: it says `more` or `canIdentify`, and a second call with `search` does the work. Without a key and with Shazam off neither field appears. Guests get steps 1 to 3 only.

## Not yet done

- The desktop still uses the PCM tap for detection and for radio. Concrete reasons it cannot be removed yet: the desktop app has no `SourceSliceHost` (the resolver and stream policy live in the daemon crate), and web-view playback (sources played inside an app window with no refetchable URL) has no stream to re-read. Moving the slice reader into a shared crate and giving the desktop context a host removes the first; the second remains tap/capture only.
- Radio uses `identify_radio_station`, which fetches a station excerpt itself; it should call the same excerpt function.
- A phone without a bundled `songrec` cannot recognize standalone (see docs/one-path.md); remote mode uses the server's SongRec.
- Timed radio lyrics in a browser that decodes the station itself: it would need the samples the listener hears with their times (the page has no tap on a cross-origin stream), or a host that listens to the same connection.
