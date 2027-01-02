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

The other route, counting once ahead of time from the monthly dump, was measured; see the next section.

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
Whether the worldwide "most issues" ranking below is built (the owner's call). Nothing of it is in the app.

## "Released most then" from the Discogs dump: measured (1 Jan 2027)

**Recommendation: build it only as a worldwide albums list for the 1950s to the 2000s**, beside "Loved
today". No country lists, nothing before 1950, not the 2010s or 2020s. Label it "Most issues on Discogs:
releases, not sales or plays". It is closer to the sales charts than today's list, but it is not a chart.

### Method
- Dump `20261201` (CC0), streamed, never stored: 11.4 GB, 19,658,112 releases, 17 minutes on one core
  (no retries, under 100 MB of memory). Kept: 12 bytes per release that has a master (138 MB, deleted).
  Naming and comparing, with the 0.64 GB masters dump: 7 minutes, 0.5 GB of memory.
- Counted per master and decade: releases **dated inside the decade**, without reissue, repress, remaster,
  promo, test pressing, unofficial and digital files. Only mostly-album masters **first released** in the
  decade (the master's year).
- Also tried: all issues including reissues; number of countries; issues times countries; at most 3 issues
  per country. On the world charts (89 entries, first 100): plain 60, all issues 61, times countries 59,
  capped 56, countries 53; in the first 50: 50, 47, 48, 46, 40. The plain count was kept.
- Scripts: `scripts/discogs-eval/` (`extract.py`, `charts.py`, `analyse.py`).

### Against sales charts
Charts, as copied into Wikipedia (not checked against the primary sources): best-selling albums per decade
for the world, the UK and Brazil and Chile; for the US, albums by weeks at number one on Billboard (1956-89)
and the best sellers by year (1990-2009); for Germany, the year-end top three and certified million sellers.
Each cell is "chart entries in our first 50 / first 100". An album on two lists counts twice. Entries are
matched by artist and title, so a few may be missed for spelling.

| Chart | Decade | Entries (on Discogs) | Discogs worldwide | Discogs, that market | Today (ListenBrainz) |
|---|---|---|---|---|---|
| World | 1960s | 6 (6) | 4 / 4 | - | 2 / 2 |
| World | 1970s | 17 (16) | 10 / 14 | - | 8 / 8 |
| World | 1980s | 22 (22) | 17 / 19 | - | 9 / 13 |
| World | 1990s | 30 (29) | 11 / 14 | - | 5 / 9 |
| World | 2000s | 14 (14) | 8 / 9 | - | 6 / 7 |
| US | 1950s | 26 (25) | 11 / 12 | 9 / 10 | 3 / 6 |
| US | 1960s | 61 (56) | 18 / 32 | 17 / 25 | 13 / 18 |
| US | 1970s | 128 (121) | 26 / 37 | 18 / 30 | 14 / 29 |
| US | 1980s | 96 (93) | 23 / 34 | 22 / 42 | 15 / 22 |
| US | 1990s | 10 (6) | 0 / 3 | 0 / 1 | 0 / 1 |
| US | 2000s | 10 (10) | 6 / 7 | 1 / 3 | 2 / 3 |
| UK | 1950s | 10 (10) | 4 / 4 | 3 / 3 | 1 / 2 |
| UK | 1960s | 20 (19) | 11 / 14 | 11 / 13 | 11 / 11 |
| UK | 1970s | 50 (47) | 17 / 25 | 17 / 22 | 13 / 17 |
| UK | 1980s | 10 (10) | 8 / 10 | 4 / 5 | 5 / 6 |
| UK | 1990s | 20 (20) | 4 / 7 | 2 / 2 | 2 / 5 |
| UK | 2000s | 93 (90) | 17 / 28 | 7 / 11 | 19 / 23 |
| Germany | 1960s | 15 (12) | 2 / 4 | 4 / 7 | 2 / 2 |
| Germany | 1970s | 38 (33) | 14 / 19 | 14 / 19 | 8 / 9 |
| Germany | 1980s | 48 (42) | 15 / 17 | 8 / 11 | 8 / 8 |
| Germany | 1990s | 68 (66) | 17 / 26 | 4 / 4 | 3 / 11 |
| Germany | 2000s | 46 (41) | 9 / 13 | 4 / 6 | 6 / 9 |
| Brazil | 1980s | 21 (19) | 6 / 6 | 5 / 5 | 4 / 6 |
| Brazil | 1990s | 37 (34) | 4 / 6 | 6 / 7 | 2 / 4 |
| Brazil | 2000s | 9 (9) | 1 / 2 | 1 / 2 | 1 / 2 |
| Chile | 1980s | 5 (4) | 0 / 0 | 1 / 2 | 0 / 0 |
| Chile | 1990s | 33 (27) | 2 / 2 | 4 / 5 | 0 / 1 |
| Chile | 2000s | 9 (8) | 0 / 0 | 1 / 1 | 0 / 0 |

Today's shipped list leaves out compilations and live albums; the charts do not. With those entries
removed from the charts and from our list too (rough: by title words and Discogs' compilation mark; 776
entries, 1950s-2000s), the first 100 hold **304 from Discogs and 230 from ListenBrainz** (first 50: 224
and 160), and Discogs is ahead in every decade except a 7-7 tie for the 1950s at 100.

So the count finds **about four in ten** of the charting studio albums in its first 100. It does not
reproduce what was popular; it is a better hint than today's listening. The two lists differ a lot: 20 to
45 of 100 albums are shared, by decade (1950s-2000s).

### Where it fails
- **Acts that collectors buy and that had many editions** rank too high (The Beatles, The Rolling Stones,
  Pink Floyd, Depeche Mode: "Violator" is first for the 1990s). Big sellers are missing from the first 100
  of the 1990s: Jagged Little Pill, Titanic, Simply Red's Stars (Spice is 75th).
- **2000s on: variants beat sales.** King Gizzard's "Polygondwanaland" (free for anyone to press, 270
  issues) is first for the 2010s; Jack White tour records lead the 2020s; one US 2000s top entry is a Kiss
  concert series with a disc per show. Capping per country helps only partly. The worldwide 2000s list is
  still plausible; 2010s and 2020s had no chart check and should not ship.
- **Countries: no.** "Country" here is where the edition was sold. For the US, UK and Germany the worldwide
  list usually matches that country's own charts better than its own list. From the 1990s one edition
  often serves "Europe" (about 9% of 1990s and 2000s releases name several countries) and the market lists collapse: the UK's
  2000s list starts with small metal and hardcore records. Chile and Brazil do better than the worldwide
  list (Chile 18 of 47 entries in the first 200, worldwide 2) and show local names, but on 2-10 issues.
- **Before 1950: no.** 2,748 albums, 134 with five issues or more, at most 12; mostly 1940s sets.
- Not evaluated: genres and styles, own first and last years, singles and EPs.

### Shipping it
- Only releases with a MusicBrainz link can open in the app. Looked up for the first 100: worldwide 1970s
  93, 1990s 98, 2000s 92; Germany 1970s 68; Brazil 1990s 82; Chile 1990s 53. The build script would look
  the IDs up (100 per request).
- Size, as tried (title, artist, year, master ID, count): top 200 per decade worldwide plus top 100 per
  decade for 40 countries, 31,503 rows: 1.9 MB, 0.8 MB gzipped. The worldwide part of all nine periods:
  105 KB, 41 KB gzipped. The recommended six decades are about two thirds of that; MusicBrainz IDs would
  add about 40 bytes a row.
- Licence: Discogs states the dumps are CC0. The Wikipedia charts served only this test and do not ship.
- Updates: old decades barely move. Run the script by hand about once a year and commit the file, as for
  `period-popularity.json`; no need per release. In CI it would be a manual job of about half an hour;
  whether GitHub's runners may download from data.discogs.com was not tried.
