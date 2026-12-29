# Connections and artist discovery

Open **Settings → Sources & artist discovery**. MusicBrainz artist search,
recordings, releases and credits work without credentials. Select the intended
artist identity when names collide. Discogs results remain separate unless a
provider supplies an explicit cross-link.

## Burrata updates

By default, each installation checks GitHub for a stable Burrata release at most once a day. Turn off **Check for new Burrata versions** in Settings → Troubleshooting to stop automatic requests. On Android, automatic checks skip metered networks. **Check now** asks GitHub immediately, even on metered networks or with daily checks off. You can check once per minute. A successful check counts for the day.

GitHub sees your IP address, the user agent `Burrata` and the previous response’s ETag, if any. Burrata sends no account, installed version, device ID or library data. **What's new** opens GitHub in your browser. Burrata never installs these updates automatically.

## Lyrics translation

Under **Settings → Connections → Lyrics translation**, choose **Translation service** and **If that fails, use**. Google Translate is free. Your AI service may charge for lyrics. Enter the endpoint, model and API key above the choices before using AI.

Existing `auto` tries Google, then configured AI, and can skip Google during its cooldown. `googleFree` and `openaiCompatible` keep their single-service behavior. Older settings without a provider still use AI. For AI followed by Google, Burrata saves `googleFree` with an optional `aiFirst: true` flag. Older readers ignore the flag and use Google alone. Saving on an older device may drop the flag.

With AI first and Google as fallback, the app sends the whole song once to AI. A failed request or a 45-second timeout goes straight to Google. A missing AI connection leaves Google available. This order applies only to songs. Word and phrase translation see the free provider. AI explanations still require their own action.

## Soulseek through slskd

For this machine, use the [prepared Docker setup](../deploy/slskd/README.md).

Run [slskd](https://github.com/slskd/slskd#quick-start) separately on the same
computer and configure its Soulseek login, API access and completed-download
folder. Burrata does not install or manage the daemon.

In Burrata, enable Soulseek, enter the local address (normally
`http://localhost:5030`), its API key and the absolute path to the daemon's
completed-download folder. With Docker, use the host-side mounted path, not the
container path. Save connections, then test them. The API key needs search and
transfer access. Soulseek credentials remain in slskd.

Once enabled with an address and API key, choose Soulseek in Search or use a
track's Download button. Review the peer,
filename, mix and available audio properties. Burrata queues and monitors the
transfer through slskd, then copies the completed file into its own acquisition
pipeline for validation, tags and library publication. The daemon's original is
retained. The folder must be readable by Burrata. A daemon connection check does
not prove that a remote peer is online or has available transfer slots.

## Spotify and YouTube playlist accounts

Connect an account in **Settings → Connections** and review the provider identity
before confirming it. Depending on platform support and the selected transport,
Burrata can make provider requests through its app-managed session or a
browser-based connection; the browser companion remains available for browser
integration and imports. The app-managed native WebView HTTP transport is
experimental and currently implemented for Linux and macOS builds. It can be opted
into in Connections and reuses the confirmed account for on-demand requests.
The native provider session requires confirmed credentials to be saved in the
operating system keyring; if secure storage is unavailable, account confirmation
fails. Burrata never asks MCP clients for streaming passwords.

A confirmed account grants provider-specific read access; confirming Spotify
does not confirm YouTube. This consent is separate from MCP tool scopes. Account
reads do not by themselves enable playlist writes. Writing changes requires a
separate opt-in for each provider and a reviewed, complete preview whose operations are supported by the playlist
capabilities before changes are sent. The current implementation and its
live qualification are different claims: Spotify app-managed reads are qualified
to one Linux account, and bounded YouTube verification covers one account and a
selected playlist only. This does not establish general account, platform,
completeness or write qualification. In MCP, remote import and refresh actions
require Control permission, previews require Read, and applying a preview
requires Manage permission.

## Subsonic and Jellyfin music servers

Open **Settings → Connections**, choose **Subsonic** or **Jellyfin**, and enter
your server URL and account credentials. For Jellyfin, use the server's direct
username and password sign-in. Burrata stores the password in the operating
system keyring and uses the Jellyfin session for library and playback requests.

Connected catalogs appear with your other music in **Library**. Use the
**Source** filter in Tracks, Artists, or Albums to browse a connected server
or your local library. You can open albums and artists, like tracks, and add
them to Burrata playlists.
Use **Refresh catalog** to look for changes. Turning off **Show
Subsonic in Library** or **Show Jellyfin in Library** hides the server catalog
from the combined browsing views while keeping tracks you saved or liked.

If a server is unavailable, you can opt in to **Try another source for the same
recording when the server is unavailable**. Burrata tries a verified match for
saved tracks and keeps the original playlist entry. When a matching source
cannot be verified, the track remains unavailable.

## Optional artist providers

- **Discogs:** enable it and enter a personal token from your Discogs developer
  settings, or choose **Import token from OneTagger** to reuse its saved token
  without showing the secret. It supplies releases, editions, labels and credits.
- **Last.fm:** enable it and enter an API key for popularity-ranked artist tracks.
  Top-track results are discovery suggestions, not verified recording matches.

Keys are held in the operating system credential store, never the library SQLite
database. Blank input preserves a saved key; the removal checkbox clears it.
Session-only keeps new credentials in memory when the secure store is unavailable.
They must be entered again after restarting.

## Local analysis and tags

Library supports All / On this device / Not on this device filters. Missing BPM
and key are analyzed in the background for registered downloads. A completed job
can still have an unknown key when the audio has no confident estimate. Library's
analysis action retries missing values; available estimates carry an approximate
marker and analysis details. Catalog and manually accepted values take priority.

Metadata review applies only checked fields. Release dates use the explicitly
selected edition. Accepted corrections are saved immediately and file tags are
updated asynchronously. Retagging verifies the registered file checksum, preserves
decoded audio, and journals replacement so an interrupted update can recover at
startup. Externally modified files are refused rather than silently overwritten.
