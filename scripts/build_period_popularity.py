#!/usr/bin/env python3
"""Make the starting file for "popular in a given period": the top 100 albums of each decade.

Public CC0 data only: Wikidata names candidates, ListenBrainz ranks them and MusicBrainz
decides date and type. The same rules as crates/burrata-providers/src/artists/period.rs.
Requests are spaced; a run takes a few minutes. Wikidata is
asked through QLever, which takes a batch of questions when the official query service is limiting them.
No keys are used.

  python3 -I scripts/build_period_popularity.py [folder to keep answers in]
"""

import datetime
import hashlib
import json
import pathlib
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

OUT = pathlib.Path(__file__).resolve().parents[1] / "crates/burrata-providers/src/artists/period-popularity.json"
AGENT = "burrata-period-file/1"
LISTENBRAINZ = "https://api.listenbrainz.org/1"
# The official service and QLever, which has the same data. Either may be limiting requests.
WIKIDATA = ("https://qlever.dev/api/wikidata", "https://query.wikidata.org/sparql")
PREFIXES = (
    "PREFIX wdt: <http://www.wikidata.org/prop/direct/> PREFIX wd: <http://www.wikidata.org/entity/> "
    "PREFIX wikibase: <http://wikiba.se/ontology#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> "
)


# With a folder as the argument, answers are kept there so that a broken run resumes.
KEPT = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else None


def fetch(url, body=None, tries=8, pause=1.2):
    if KEPT is None:
        return ask(url, body, tries, pause)
    file = KEPT / hashlib.sha256((url + json.dumps(body)).encode()).hexdigest()
    if file.exists():
        return json.loads(file.read_text(encoding="utf-8"))
    value = ask(url, body, tries, pause)
    KEPT.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps(value), encoding="utf-8")
    return value


def ask(url, body, tries, pause):
    headers = {"User-Agent": AGENT, "Accept": "application/sparql-results+json, application/json"}
    if body is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    for attempt in range(tries):
        try:
            with urllib.request.urlopen(urllib.request.Request(url, body, headers), timeout=60) as reply:
                value = json.load(reply)
            time.sleep(pause)
            return value
        except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
            if attempt + 1 == tries:
                raise
            print("  again after", error, url.split("?")[0])
            # A service that says to slow down is given a full minute and more.
            time.sleep(70 if getattr(error, "code", 0) == 429 else min(5 * (attempt + 1), 20))


def question(query):
    for round_ in range(20):
        for endpoint in WIKIDATA:
            url = endpoint + "?" + urllib.parse.urlencode({"format": "json", "query": query})
            try:
                return ask(url, None, 1, 20)
            except (urllib.error.URLError, TimeoutError, json.JSONDecodeError) as error:
                print("  again after", error, endpoint)
        time.sleep(75)
    raise SystemExit("No Wikidata query service answered. Run again later.")


def candidates(first, last):
    query = (
        PREFIXES + "SELECT DISTINCT ?mbid ?date ?n ?kind WHERE { ?rg wdt:P436 ?mbid; wdt:P577 ?date; wikibase:sitelinks ?n. "
        "OPTIONAL { ?rg wdt:P31 ?kind. VALUES ?kind { wd:Q222910 wd:Q209939 } } "
        f'FILTER(?date >= "{first:04}-01-01T00:00:00Z"^^xsd:dateTime && '
        f'?date <= "{last:04}-12-31T00:00:00Z"^^xsd:dateTime) }} ORDER BY DESC(?n) LIMIT 400'
    )
    kept = KEPT / f"wikidata-{first}.json" if KEPT else None
    if kept and kept.exists():
        rows = json.loads(kept.read_text(encoding="utf-8"))
    else:
        rows = question(query)["results"]["bindings"]
        if kept:
            KEPT.mkdir(parents=True, exist_ok=True)
            kept.write_text(json.dumps(rows), encoding="utf-8")
    print(f"  {first}s: {len(rows)} Wikidata rows")
    found = {}
    for row in rows:
        mbid = row["mbid"]["value"].lower()
        if len(mbid) == 36 and all(c in "0123456789abcdef-" for c in mbid):
            found[mbid] = found.get(mbid, False) or "kind" in row
    return found


def listeners(ids):
    counts = {}
    for start in range(0, len(ids), 500):
        for row in fetch(f"{LISTENBRAINZ}/popularity/release-group", {"release_group_mbids": ids[start:start + 500]}):
            if row.get("total_user_count"):
                counts[row["release_group_mbid"]] = row["total_user_count"]
    return counts


def details(ids):
    """{id: (title, artist, date, primary type, compilation or live)} from MusicBrainz."""
    url = "https://musicbrainz.org/ws/2/release-group?" + urllib.parse.urlencode(
        {"fmt": "json", "limit": 100, "query": "rgid:(" + " OR ".join(ids) + ")"}
    )
    found = {}
    # MusicBrainz's search is often "busy"; this run can wait, the app cannot.
    for group in fetch(url, tries=60, pause=2)["release-groups"]:
        artist = "".join(c.get("name", "") + c.get("joinphrase", "") for c in group.get("artist-credit", []))
        if artist and group.get("first-release-date"):
            found[group["id"]] = (
                group["title"],
                artist,
                group["first-release-date"],
                group.get("primary-type", ""),
                bool({"Compilation", "Live"} & set(group.get("secondary-types", []))),
            )
    return found


def main():
    top = fetch(f"{LISTENBRAINZ}/stats/sitewide/release-groups?range=all_time&count=1000")
    top = [r["release_group_mbid"] for r in top["payload"]["release_groups"] if r.get("release_group_mbid")]
    decades = {first: candidates(first, first + 9) for first in range(1950, 2030, 10)}
    everything = list(dict.fromkeys([*top, *(mbid for found in decades.values() for mbid in found)]))
    counts = listeners(everything)
    known = {}
    ranked = sorted((m for m in everything if m in counts), key=lambda m: (-counts[m], m))
    result = {}
    for first, found in decades.items():
        pool = [m for m in ranked if m in found or m in top]
        rows, left_out = [], 0
        for position, mbid in enumerate(pool):
            if len(rows) == 100:
                break
            if mbid not in known:
                # Ask for the next hundred that could matter: any decade's may share them.
                wanted = [m for m in pool[position:] if m not in known][:100]
                answer = details(wanted)
                known.update({m: answer.get(m) for m in wanted})
            row = known[mbid]
            if not row or not first <= int(row[2][:4]) <= first + 9 or row[3] != "Album":
                continue
            if row[4] or found.get(mbid):
                left_out += 1
                continue
            rows.append([mbid, row[0], row[1], row[2], counts[mbid]])
        result[str(first)] = {"leftOut": left_out, "rows": rows}
        print(f"{first}s: {len(rows)} albums, {left_out} left out, first {rows[0][2]} - {rows[0][1]}")
    at = datetime.datetime.now(datetime.timezone.utc).replace(microsecond=0).isoformat()
    text = json.dumps({"at": at, "decades": result}, ensure_ascii=False, separators=(",", ":"))
    OUT.write_text(text.replace('],["', '],\n["') + "\n", encoding="utf-8")
    print(OUT.name, OUT.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
