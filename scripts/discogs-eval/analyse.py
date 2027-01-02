#!/usr/bin/env python3
"""Rank masters per decade from extract.py's records, name them from the masters dump, compare with charts.

usage: analyse.py DATA_DIR CHARTS_JSON SHIPPED_LISTENBRAINZ_JSON
CHARTS_JSON (from charts.py): {name: {"area": "world"|country, "decade": 1970, "rows": [[artist, title], ...]}}
Writes DATA_DIR/names.json (cache) and DATA_DIR/result.json; prints the tables used in the spec.
"""
import collections, gzip, html, json, re, sys, unicodedata, urllib.request
import xml.etree.ElementTree as ET
import numpy as np

B = {n: 1 << i for i, n in enumerate(["Album", "LP", "Single", "EP", "Compilation", "Reissue", "Repress",
     "Remastered", "Promo", "Unofficial Release", "Club Edition", "Test Pressing", "Mini-Album", "box", "file", "Sampler"])}
NOT_THEN = B["Reissue"] | B["Repress"] | B["Remastered"] | B["Promo"] | B["Unofficial Release"] | B["Test Pressing"] | B["file"]
DECADES = [1900] + list(range(1950, 2030, 10))  # 1900 stands for everything before 1950
DEPTH = 3000
VARIANTS = ["all", "then", "countries", "product", "capped"]
CAP = 3  # pressings counted per country, against colour variants and one-per-concert series


def load(data):
    meta = json.load(open(data + "/meta.json"))
    r = np.fromfile(data + "/records.bin", dtype=[("m", "<u4"), ("y", "<u2"), ("c", "<u2"), ("f", "<u2"), ("g", "<u2")])
    return meta, r


def albums_of(r, size):
    """Masters that are mostly albums, and mostly compilations."""
    total = np.bincount(r["m"], minlength=size)
    share = lambda mask: np.bincount(r["m"][(r["f"] & mask) != 0], minlength=size)
    album = share(B["Album"] | B["LP"] | B["Mini-Album"])
    short = share(B["Single"] | B["EP"])
    return (album > short) & (album * 3 >= total), share(B["Compilation"]) * 2 > total


def top(ids, score, tie, depth):
    order = np.lexsort((tie, score))[::-1][:depth]
    return [(int(ids[i]), int(score[i]), int(tie[i])) for i in order]


def rank(meta, r):
    size = int(r["m"].max()) + 1
    album, comp = albums_of(r, size)
    names = [html.unescape(c) for c in meta["countries"]]
    regions = re.compile(r"&|,|^$|Europe|Worldwide|Scandinavia|Benelux|Unknown|Africa$|Asia|America$|Gulf|Baltic|Balkans")
    real = np.array([not regions.search(c) or c == "South Africa" for c in names])
    r = r[album[r["m"]]]
    lists = {}
    for decade in DECADES:
        lo, hi = (1880, 1950) if decade == 1900 else (decade, decade + 10)
        d = r[(r["y"] >= lo) & (r["y"] < hi)]
        then = d[(d["f"] & NOT_THEN) == 0]
        ids, count = np.unique(then["m"], return_counts=True)
        pairs = np.unique((then["m"][real[then["c"]]].astype(np.uint64) << 16) | then["c"][real[then["c"]]])
        cid, cn = np.unique((pairs >> 16).astype(np.uint32), return_counts=True)
        countries = np.zeros(len(ids), np.int64)
        countries[np.searchsorted(ids, cid)] = cn
        inreal = then[real[then["c"]]]
        pair, n_pair = np.unique((inreal["m"].astype(np.uint64) << 16) | inreal["c"], return_counts=True)
        capped = np.zeros(len(ids), np.int64)
        np.add.at(capped, np.searchsorted(ids, (pair >> 16).astype(np.uint32)), np.minimum(n_pair, CAP))
        lists["world/%d/capped" % decade] = top(ids, capped, countries, DEPTH)
        aid, acount = np.unique(d["m"], return_counts=True)
        lists["world/%d/all" % decade] = top(aid, acount, acount, DEPTH)
        lists["world/%d/then" % decade] = top(ids, count, countries, DEPTH)
        lists["world/%d/countries" % decade] = top(ids, countries, count, DEPTH)
        lists["world/%d/product" % decade] = top(ids, count * countries, count, DEPTH)
        # country lists: pressings made for that market
        n = np.bincount(then["c"], minlength=len(names))
        wanted = {names.index(c) for c in ("US", "UK", "Germany", "Brazil", "Chile") if c in names}
        wanted |= set(np.argsort(np.bincount(r["c"], minlength=len(names)) * real)[::-1][:40].tolist())
        for c in wanted:
            cids, ccount = np.unique(then["m"][then["c"] == c], return_counts=True)
            tie = count[np.searchsorted(ids, cids)]
            lists["%s/%d/then" % (names[c], decade)] = top(cids, ccount, tie, DEPTH if names[c] in ("US", "UK", "Germany", "Brazil", "Chile") else 400)
        lists["stats/%d" % decade] = {"albumReleases": int(len(d)), "then": int(len(then)), "masters": int(len(ids)),
                                     "ge5": int((count >= 5).sum()), "ge20": int((count >= 20).sum())}
    flags = collections.Counter()
    for name in ("Reissue", "Repress", "Remastered", "Promo", "Unofficial Release", "Compilation"):
        flags[name] = round(float(((r["f"] & B[name]) != 0).mean()), 4)
    return lists, {int(i) for i in np.nonzero(comp)[0]}, flags


def norm(s):
    s = unicodedata.normalize("NFKD", s.lower()).encode("ascii", "ignore").decode()
    s = re.sub(r"\(.*?\)|\[.*?\]", " ", s).replace("&", " and ")
    s = re.sub(r"[^a-z0-9]+", " ", s).strip()
    return re.sub(r"^(the|a|die|der|das|los|las) ", "", s).replace(" ", "")


def keys(title):
    """Soundtracks and casts are listed under many forms of one title."""
    if title.strip().lower() == "untitled":
        title = "Led Zeppelin IV"  # Discogs' name for that album; artist still has to match
    out = set()
    for form in (title, re.split(r": | - | \u2013 ", title)[0]):  # also without a subtitle
        t = norm(form)
        out |= {t, re.sub(r"(originalsoundtrack|soundtrack|originalbroadwaycast|originalcast|ost)$", "", t)}
    return out - {""}


def name_masters(data, month, wanted_ids, wanted_titles):
    url = ("https://data.discogs.com/?download=data%%2F%s%%2Fdiscogs_%s_masters.xml.gz" % (month[:4], month))
    request = urllib.request.Request(url, headers={"User-Agent": "discogs-dump-eval/1.0"})
    found = {}
    with urllib.request.urlopen(request, timeout=90) as response, gzip.GzipFile(fileobj=response) as stream:
        events = ET.iterparse(stream, events=("start", "end"))
        _, root = next(events)
        for event, e in events:
            if event != "end" or e.tag != "master":
                continue
            i = int(e.get("id"))
            title = e.findtext("title") or ""
            if i in wanted_ids or keys(title) & wanted_titles:
                artists = [re.sub(r" \(\d+\)$", "", a.findtext("name") or "") for a in e.findall("artists/artist")]
                found[i] = [artists, title, int(e.findtext("year") or 0),
                            [g.text for g in e.findall("genres/genre")], [s.text for s in e.findall("styles/style")]]
            root.clear()
    return found


LOOSE = re.compile(r"soundtrack|cast|various|verschiedene|^ost$|filmmusik")


def matches(artist, title, master):
    names, t = master[0], master[1]
    if not keys(title) & keys(t):
        return False
    a = norm(artist)
    if LOOSE.search(a):
        return True
    return any(x and (x in a or a in x) for x in (norm(n) for n in names))


def main():
    data, charts_file, shipped_file = sys.argv[1:4]
    charts = json.load(open(charts_file))
    meta, r = load(data)
    lists, comp, flags = rank(meta, r)
    wanted_ids = {row[0] for k, v in lists.items() if not k.startswith("stats") for row in v[:600]}
    shipped = json.load(open(shipped_file))["decades"]
    wanted_titles = set()
    for c in charts.values():
        for _, t in c["rows"]:
            wanted_titles |= keys(t)
    for v in shipped.values():
        for row in v["rows"]:
            wanted_titles |= keys(row[1])
    try:
        names = {int(k): v for k, v in json.load(open(data + "/names.json")).items()}
    except FileNotFoundError:
        every = {row[0] for k, v in lists.items() if not k.startswith("stats") for row in v}
        names = name_masters(data, meta["month"], every, wanted_titles)
        json.dump(names, open(data + "/names.json", "w"))
    bytitle = collections.defaultdict(list)
    for i, m in names.items():
        for k in keys(m[1]):
            bytitle[k].append(i)

    def ranked(area, decade, variant, first=True, no_comp=False):
        """The list as it would ship: only albums first released in the decade."""
        out = []
        for row in lists.get("%s/%d/%s" % (area, decade, variant), []):
            m = names.get(row[0])
            if not m or (no_comp and row[0] in comp):
                continue
            if first and decade != 1900 and not decade <= m[2] < decade + 10:
                continue
            if first and decade == 1900 and not 0 < m[2] < 1950:
                continue
            out.append((row, m))
        return out

    def hits(rows, listed, n):
        """How many chart entries are within our first n, and which are not."""
        head = listed[:n]
        missed = [(a, t) for a, t in rows if not any(matches(a, t, m) for m in head)]
        return len(rows) - len(missed), missed

    result = {"flags": flags, "stats": meta["stats"], "scores": {}, "lists": {}, "missed": {}}
    for name, c in sorted(charts.items()):
        d, rows = c["decade"], c["rows"]
        row = {"entries": len(rows)}
        row["exists"] = sum(any(matches(a, t, names[i]) for k in keys(t) for i in bytitle.get(k, [])) for a, t in rows)
        variants = VARIANTS if c["area"] == "world" else ["then"]
        for v in variants:
            for first in (True, False):
                listed = [m for _, m in ranked(c["area"], d, v, first)]
                row[v + ("" if first else "/anyFirstYear")] = [hits(rows, listed, n)[0] for n in (50, 100, 200)]
        if c["area"] != "world":  # is the worldwide list better than the market's own?
            listed = [m for _, m in ranked("world", d, "then")]
            row["worldThen"] = [hits(rows, listed, n)[0] for n in (50, 100, 200)]
        if str(d) in shipped:  # today's list (ListenBrainz), first 100
            listed = [[[x[2]], x[1], 0] for x in shipped[str(d)]["rows"]]
            row["listenbrainz"] = [hits(rows, listed, n)[0] for n in (50, 100)]
        listed = [m for _, m in ranked(c["area"], d, "then")]
        result["missed"][name] = hits(rows, listed, 100)[1][:12]
        result["scores"][name] = row
        print(name, json.dumps(row))
    for decade in DECADES:
        areas = ["world"] + (["US", "UK", "Germany", "Brazil", "Chile"])
        for area in areas:
            for v in (VARIANTS if area == "world" else ["then"]):
                k = "%s/%d/%s" % (area, decade, v)
                result["lists"][k] = [[", ".join(m[0]), m[1], m[2], x[1], x[2], m[3][:1], x[0] in comp]
                                      for x, m in ranked(area, decade, v)[:100]]
        result["lists"]["stats/%d" % decade] = lists["stats/%d" % decade]
        if str(decade) in shipped:
            ours = [m for _, m in ranked("world", decade, "then")[:100]]
            theirs = shipped[str(decade)]["rows"]
            result["stats"]["same-as-listenbrainz/%d" % decade] = [
                sum(any(matches(x[2], x[1], m) for m in ours) for x in theirs), len(theirs)]
    # the file that would ship: world top 200 and 40 countries top 100 per decade
    pack = {"world": {}, "countries": {}}
    counted = collections.Counter()
    for c in meta["countries"]:
        c = html.unescape(c)
        counted[c] = sum(len(lists.get("%s/%d/then" % (c, d), [])) for d in DECADES)
    forty = [c for c, n in counted.most_common(40) if n]
    for d in DECADES:
        row = lambda x, m: [x[0], m[1], ", ".join(m[0]), m[2], x[1]]
        pack["world"][d] = [row(*p) for p in ranked("world", d, "then")[:200]]
        for c in forty:
            pack["countries"].setdefault(c, {})[d] = [row(*p) for p in ranked(c, d, "then")[:100]]
    raw = json.dumps(pack, ensure_ascii=False, separators=(",", ":")).encode()
    result["file"] = {"bytes": len(raw), "gzip": len(gzip.compress(raw, 9)), "countries": forty,
                      "rows": sum(len(v) for v in pack["world"].values()) + sum(len(v) for c in pack["countries"].values() for v in c.values()),
                      "worldOnlyBytes": len(json.dumps(pack["world"], ensure_ascii=False, separators=(",", ":")).encode()),
                      "worldOnlyGzip": len(gzip.compress(json.dumps(pack["world"], ensure_ascii=False).encode(), 9)),
                      "countryRowsByDecade": {d: sum(len(pack["countries"][c][d]) for c in forty) for d in DECADES}}
    json.dump(result, open(data + "/result.json", "w"), ensure_ascii=False)
    print(json.dumps({k: result[k] for k in ("flags", "file")}))


if __name__ == "__main__":
    main()
