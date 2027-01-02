# Popular in a given period (data and command)

Status: "Loved today" approved and built as a command (`get_period_popularity`), 1 Jan 2027. No page yet.
No AI key anywhere.

## What the person gets
A period (1950s … 2020s, "Earlier" = before 1950, or own first and last year), optionally a country and a
genre, and a ranked list of releases (albums, EPs, singles) **first released** in that period.

- **Loved today** (build first): ranked by how many ListenBrainz users listen to it now. Not sales, not
  what people played at the time. ListenBrainz users lean Western, rock and recent.
- **Released most then** (not in the first version, see below).
- Country means where the artist or release is from, not where it was sold or heard.
- Songs are not ranked in the first version: no source dates and places single songs well enough.

## How "Loved today" is found
Nobody offers "most popular of 1970–1979". Candidates come from two places and ListenBrainz ranks them.
1. **Wikidata**: releases with a MusicBrainz release-group ID, dated in the period, from the country, of
   the genre, most widely written about first, up to 400 rows (about 150–300 distinct). One request.
2. **ListenBrainz all-time top 1000 releases**, when no country or genre is chosen: fetched and dated once,
   reused for every period. It supplies recent hits that Wikidata's order misses.
3. One ListenBrainz request gives listener counts for all candidates. Details come from one MusicBrainz
   search per 100 releases (title, artist, first release date, type, compilation and live marks), in rank
   order and only as far as the page needs. A release dated outside the period is dropped.
MusicBrainz cannot order by popularity, and answers "busy" at times; ListenBrainz's copy stands in then.

## Measured (live, 1 Jan 2027, no keys)
| Case | Wikidata | With listeners | Top results |
|---|---|---|---|
| 1950s, world | 20 s* | 152 | Chuck Berry Is on Top 14,969; Kind of Blue 13,360 |
| 1970s, world | 14 s | 253 | Rumours 28,789; A Night at the Opera 26,693; Dark Side 26,526 |
| 1990s, world | 3 s | 232 | Nevermind 36,283; OK Computer 31,786 |
| 2010s, world | 7 s | 129 | Teenage Dream, 21, 1989 |
| before 1950 | 16 s | 124 | Christmas Songs by Sinatra 6,561; Walking Blues 2,110 |
| 1970s, Germany | 9 s | 190 | Die Mensch-Maschine 8,649; Ege Bamyası; Autobahn |
| 1960s, Brazil | 6 s | 142 | Jobim, Os Mutantes, Sérgio Mendes |
| 1990s, Poland | 7 s | 173 | Behemoth 1,100; Vader; Myslovitz |
| 1950s jazz | 9 s | 193 | Kind of Blue, Time Out |
| 1980–99 French hip hop | 12 s | 67 | IAM, Manau, MC Solaar |
\* with a first, slower form of the query, which took up to 36 s. The other steps take about 1 s each.

Each source alone is poor, which is why both are used:
- Top 1000 alone: 1 album from the 1950s, 25 from the 1960s, 64 from the 1970s, 10 German ones in all.
- Wikidata alone: it holds 52 of the top list's 64 albums of the 1970s, 43 of 130 of the 1990s and
  only 13 of 303 of the 2010s.

Limits to say in the app (behind the info button):
- Before 1950: after the first few, listener numbers fall below 1,500; most are later compilations or
  single songs, and before 1930 there is next to nothing. Some dates are wrong.
- Small countries and narrow genres give short lists with small numbers.
- Recent decades for one country or genre rest on Wikidata alone and will miss hits.

## Cost and caching
- Whole decades worldwide, albums, the first 100: from `period-popularity.json`, shipped with the app (made
  by `scripts/build_period_popularity.py`, marked with its date). At once and without any request.
- Anything else, first time: Wikidata, ListenBrainz listeners, then MusicBrainz for 100 releases at a time
  (date, type, compilation and live marks); ListenBrainz's copy when MusicBrainz is busy, which lacks
  those marks (Wikidata's still apply). About **5–20 s** cold.
- Saved on disk and shown at once afterwards. One older than 30 days is still shown, with its date, and
  renewed behind the answer when it is opened. Nothing runs while nobody uses the filter.
- World lists also use the all-time top 1000: fetched and dated after the first use (about a minute, in
  the background); the answer says `incomplete` until then.
- Wikidata limits hard at times: on 1 Jan 2027 it allowed one request a minute during an outage. A refused
  request gives the one failure sentence with Retry; saved and shipped lists keep working.

## "Released most then": not as asked
Discogs refused both search and a master's versions without a key (401). So it needs the person's own
Discogs key, and I could not measure it. By its documented limits it would be poor even with a key:
counting dated issues means reading every release of the period and country (search returns at most
10,000, 100 per request, 60 requests a minute), and asking per album is 1 request each, about 2 minutes
for 100 candidates that were already chosen by today's fame.

Better: count once, ahead of time, from Discogs' monthly data dump (public domain): top 200 albums per
year and country, shipped as a small data file. Real counts of issues, instant, no key, any own period.
It is a separate job (a build script and a data file, sized when tried). Label: "Most issues on Discogs:
releases, not sales or plays". Until then the ranking is not offered. The owner
is asked about this; there is no option for it anywhere.

## Command
`get_period_popularity` {fromYear, toYear, countryCode?, genre?, type? = album|ep|single|all,
includeCompilations?, offset?, limit ≤ 50}: one command for app, guests (only with online search, charged
like other searches), MCP and CLI (`popular --from 1970 --to 1979 --country DE`).
Returns {provider, items: [{rank, releaseGroupMbid, title, artist, artistMbid?, firstReleased, type,
listeners}], nextOffset, asOf, leftOut, incomplete}. Albums by default; compilations and live albums left
out unless asked for, `leftOut` counting them up to the end of the page. Public data only.
Errors: "Check the years, country, genre or page." or "The popular releases list could not be loaded."

## Decided
Albums by default with `type`; MusicBrainz decides dates; no songs in this version.

## Open
Whether "Released most then" is built from the Discogs dump (the owner's call).
