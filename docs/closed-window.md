# Keep playing when the window is closed

Settings → Playback → Listening. Off by default; desktop only. Code:
`src-tauri/src/background_window.rs`, `src/lib/closed-window.ts`, `src/lib/page-unload.ts`.
With the setting off, closing the window quits as before.

## Close

The window hides at once.

- Nothing plays here and no guest is listening: the app quits.
- Otherwise it keeps running. The page is asked what it still needs. With nothing, the
  window and its web view are destroyed; else the window stays hidden and the page reports
  again every 5 s until it may be destroyed.

The page keeps itself for: sound it plays itself, autoplay radio after the queue, a loaded
radio station, track detection, other open tabs, an open dialog, unsaved text, work it drives.

A guest counts as listening for 10 minutes after the last request it made.

## While closed

Playback, queue, media keys, MPRIS and play history go on without the page. A backup uses
the settings the page handed over before it was destroyed.

## Reopen

Starting Burrata again, MPRIS `Raise`, or a Dock click (macOS) shows the window, building a
new one if needed. The new page returns to the same view, with the queue and Now Playing as
they were, and takes the running playback as it is. There is no second process or player.

## Quit

MPRIS `Quit` or the normal shutdown signal. Also by itself after 30 minutes in which nothing
played, no guest listened and no work ran: downloads, imports, device sync that this computer
started, backup, library analysis.

## Per system

Windows media controls belong to a window, so they have a hidden one of their own that lives
as long as the app.
