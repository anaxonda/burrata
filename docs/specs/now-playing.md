# Now Playing corrections and artist information

## Tap to the beat

On desktop, web and Android, steady taps set the song’s beat position and tempo.
When the calculated grid fits, including at half or double tempo, preserve its
local timing. Otherwise use the tapped period and position and tell the listener.
Reject too few or uneven taps. Use the existing song correction for storage and
undo. Remove beat correction restores the calculated grid. Radio corrections
stay with the live session and guest corrections stay in the browser.

## Artist information

Only ask the configured AI service when the owner allows it. Send one request
at a time per artist and reuse cached answers for the song. Pause requests
to that service for a minute after HTTP 429 or 503. Guests only read saved texts.
