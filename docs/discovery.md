# Discover music and control playback

Open **Search** with the search box empty to browse **Radio**, **Concerts**,
**Venues**, or **Works**. Which pages and actions you see depends on the
connections and permissions available in your session.

You can also start with a regular online search in **All**. Try one of these
queries and select the suggested shortcut. Your original text stays in Search.
Typing a shortcut by itself leaves you in the regular search.

| Try typing | Where it leads |
| --- | --- |
| `radio stations in Canada` | Radio with Canada selected |
| `concerts by Grateful Dead` | Concerts for that artist |
| `venues played by Phish` | Venues from that artist’s shows |
| `live versions of Ripple by Grateful Dead` | A search for a song within an artist’s shows |
| `works by Johann Sebastian Bach` | The Works browser |

Use the chips above the results to remove individual filters. **Reset filters**
clears them together. On a phone the Search options button shows the number
of active filters.

## Radio

Search by name, country, genre, or a combination. If the stations report
regions, use **Region in results** to narrow the list you already
have. **Show station map** plots the results that have supplied coordinates.
The list includes stations with no map location.

- Choose **Map** or **Globe**. Select a marker to see its stations. A number
  shows how many stations share the marker. Use **+** after selecting one to
  zoom in around that group.
- Drag the globe to turn it. Zoom in to drag the flat map. The arrow buttons
  move the view using a keyboard or a tap. **Reset view** returns to the world
  view.
- Use **Save station** to add a station to **Saved stations**. In a guest
  browser, **Favorite station** saves a personal favorite for that host.
  Clearing the site’s data also clears those favorites. Guests need the
  corresponding permission below to open a favorite again.

## Sharing with guests

On the host, open **Settings → Connections → Devices & Sharing**. Use
**Guest QR & link** to start sharing. Set defaults under **Permissions →
Guests**. To change an existing guest’s access, use **Connected guests →
What they can do**.

- **Search online** lets guests browse public directory stations. When a
  station reports its current artist and song, Burrata can also look for
  untimed lyrics. Concert and work searches depend on the available providers.
- **Your radio stations** lets guests tune the stations you share, even with
  online search off. Saving a favorite leaves the host’s library unchanged.
  Burrata checks the address against its built-in stations and public directory
  results. You can remove a station marked **Unavailable to guests** from an
  existing selection, but you can’t add it until Burrata can verify it.
  If you see **Guest availability unverified**, check the list on the host.
  A guest who sees **Could not load shared stations** can choose **Try again**.
- **Keep guest access open after restart** reopens an active guest link with
  the same code and expiry. A stopped or expired link stays closed. A network
  change can change the address. The setting restores access only. Playback
  has its own resume controls.

## Concerts and venues

Choose **Concerts** on an artist page. On narrow phones, look in the artist’s
**More** menu. For a song, choose **Find live versions** in its track actions.
You can also use **Find artists** in Concerts and select
the matching artist on Relisten. Check the identity if two names look alike.

**Shows** lets you browse by year. **Venues** narrows the shows to a location
that artist played. Open a date and use **Source** to compare recordings and
their published tracklists. **Show on Relisten** and **This source on Relisten**
open the provider in your browser. Back returns you to the previous list.

**Live songs** searches the artist’s song index when Relisten has one.
Otherwise, open a few shows first. The results will say when only tracklists
from shows you’ve viewed were searched. Missing or incomplete tracklists can
leave out performances.

When available, **Find on YouTube** runs a separate search for a song at the
show. **Check for a timestamp** looks for a published time or chapter you can
open. A possible concert video with no timestamp may still need manual
checking. These links leave your playback source unchanged.

## Works and sheet music

In **Works**, start with a composer or a catalogue number. Follow a movement
to its linked recordings, then narrow the results by credited performer or
role. Use **Find this work on IMSLP** on a work page to open a score
search in your browser. See
[Browse works and scores](composed-works.md) for coverage and search tips.

## When an album has missing audio

From an artist’s [Discography](artist-discography.md), open the album title
or cover. **Preview tracks** lets you stay on the artist page. As the library
owner, if you have a public or unlisted YouTube playlist of the right
edition, open the album’s actions and choose
**Choose a source for missing songs…**.

1. Enter the playlist URL or ID and choose **Review playlist**.
2. Check the artist and edition, then compare each track with the proposed
   playlist position and video title. Only rows marked **Usable for fallback**
   can supply missing audio. You can close the preview without saving.
3. Choose **Link playlist** or **Replace linked playlist** to confirm. To
   remove the link later, open the same dialog and choose **Unlink playlist**.

The link applies to that edition. It gives Burrata a fallback to try when
looking for audio. A playlist match alone cannot verify a particular recording
or guarantee that the video is available.

## Pause at the end of a song

Right-click **Play** or **Pause**, press and hold it on a phone, or focus it
and press **Shift+F10**. The same gesture cancels a marker on the current
song. For a later song, open its queue menu and choose **Pause after this
track**. Use **Cancel pause marker** to remove it.

One marker follows one queue entry, even if the same song appears twice.
Setting a new marker replaces the old one. Skipping or removing the marked
entry clears it. When the song ends, the next entry waits at the beginning.
The marker takes precedence over repeat-one for that transition. At the end
of a non-repeating queue, pressing Play restarts the last song. Live radio
has no fixed song boundary for this control.

For terminal playback, see the [CLI guide](cli.md). For control through an
agent, see [MCP setup and connection status](mcp.md).

## Appearance

In **Settings → General → Appearance**, turn on **Print theme** to choose
a **Print palette** and **Button corners**. The choices stay on this device. Turn off
Print theme to return to your usual light, dark, or system setting.
