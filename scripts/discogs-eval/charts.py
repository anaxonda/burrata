#!/usr/bin/env python3
"""Turn saved Wikipedia wikitext of sales charts into {name: {area, decade, rows: [[artist, title]]}}.

usage: charts.py fetch DIR      download the pages (waits between requests)
       charts.py parse DIR OUT
"""
import collections, glob, json, re, sys, time, urllib.parse, urllib.request

PAGES = {**{"uk%d" % d: ("en", "List of best-selling albums of the %ds in the United Kingdom" % d) for d in (1950, 1960, 1970, 1980, 1990)},
         "uk2000": ("en", "List of best-selling albums of the 2000s (decade) in the United Kingdom"),
         **{"us%d" % y: ("en", "List of Billboard 200 number-one albums of %d" % y) for y in range(1956, 1990)},
         "usyear": ("en", "List of best-selling albums by year in the United States"),
         "deyear": ("de", "Liste der Top-3-Platzierungen in den deutschen Album-Jahrescharts"),
         "deall": ("en", "List of best-selling albums in Germany"),
         "br": ("en", "List of best-selling albums in Brazil"), "cl": ("en", "List of best-selling albums in Chile"),
         "world": ("en", "List of best-selling albums")}


def fetch(folder):
    for name, (lang, title) in PAGES.items():
        url = "https://%s.wikipedia.org/w/api.php?" % lang + urllib.parse.urlencode(
            {"action": "parse", "page": title, "prop": "wikitext|revid", "redirects": 1, "format": "json", "formatversion": 2})
        for attempt in range(5):
            try:
                request = urllib.request.Request(url, headers={"User-Agent": "discogs-dump-eval/1.0"})
                page = json.load(urllib.request.urlopen(request, timeout=60))["parse"]
                open("%s/%s.wiki" % (folder, name), "w").write(page["wikitext"])
                print(name, page["revid"])
                break
            except Exception as error:
                print(name, error)
                time.sleep(20)
        time.sleep(3)


def clean(s):
    s = re.sub(r"<!--.*?-->", "", s, flags=re.S)
    s = re.sub(r"<ref[^>]*/>|<ref[^>]*>.*?</ref>", "", s, flags=re.S)
    s = re.sub(r"\{\{(?:[Ss]ortname)\|([^|}]*)\|([^|}]*)[^}]*\}\}", r"\1 \2", s)
    s = re.sub(r"\{\{[Ss]ort\|[^|{}\[\]]*(?:\|)(.*?)\}\}\s*$", r"\1", s, flags=re.S)
    s = re.sub(r"\{\{[Ss]ort\|[^|]*\|", "", s)
    s = re.sub(r"\{\{(?:ill|interlanguage link)\|([^|}]*)[^}]*\}\}", r"\1", s)
    s = re.sub(r"\{\{(?:center|nowrap)\|", "", s)
    s = re.sub(r"\{\{[^{}]*\}\}", "", s)
    s = re.sub(r"\[\[(?:File|Datei):[^\]]*\]\]", "", s)
    s = re.sub(r"\[\[(?:[^\]|]*\|)?([^\]]*)\]\]", r"\1", s)
    s = re.sub(r"<br\s*/?>|<small>.*?</small>|<[^>]+>", " ", s, flags=re.S)
    return s.replace("'''", "").replace("''", "").replace("}}", "").strip()


def cells(line):
    """Split one wikitext line into (attributes, value) cells."""
    out, depth, current = [], 0, ""
    i = 1
    while i < len(line):
        pair = line[i:i + 2]
        if pair in ("{{", "[["):
            depth += 1
        elif pair in ("}}", "]]"):
            depth -= 1
        if pair in ("||", "!!") and depth == 0:
            out.append(current)
            current, i = "", i + 2
            continue
        current += line[i]
        i += 1
    out.append(current)
    split = []
    for cell in out:
        m = re.match(r"\s*((?:[\w-]+\s*=\s*(?:\"[^\"]*\"|[^\s|\[{]+)\s*;?\s*)+)\|(?!\|)(.*)", cell, re.S)
        split.append((m.group(1), m.group(2)) if m else ("", cell))
    return split


def tables(text):
    """Every wikitable as (header names, rows), with row spans filled in."""
    text = re.sub(r"<!--.*?-->", "", text, flags=re.S)
    text = re.sub(r"<ref[^>]*/>|<ref[^>/]*>.*?</ref>", "", text, flags=re.S)
    for body in re.findall(r"^\{\|(.*?)^\|\}", text, flags=re.S | re.M):
        rows, row = [], []
        for line in body.split("\n")[1:]:
            line = line.strip()
            if line.startswith("|-"):
                rows.append(row)
                row = []
            elif line.startswith("|+"):
                continue
            elif line[:1] in ("|", "!"):
                row += [(line[0], a, v) for a, v in cells(line)]
            elif row:
                row[-1] = (row[-1][0], row[-1][1], row[-1][2] + " " + line)
        rows.append(row)
        header, out, held = [], [], {}
        for row in filter(None, rows):
            if not out and all(kind == "!" for kind, _, _ in row):
                header = [clean(v).lower() for _, _, v in row]
                continue
            full, queue, column = [], list(row), 0
            while queue or column in held:
                if column in held:
                    left, value = held[column]
                    held[column] = (left - 1, value)
                    if left == 1:
                        del held[column]
                else:
                    _, attributes, value = queue.pop(0)
                    span = re.search(r"rowspan\s*=\s*\"?(\d+)", attributes)
                    if span and int(span.group(1)) > 1:
                        held[column] = (int(span.group(1)) - 1, value)
                full.append(value)
                column += 1
            out.append(full)
        yield header, out


def column(header, *words):
    for i, h in enumerate(header):
        if any(w in h for w in words):
            return i
    return None


def year_of(s):
    m = re.search(r"\b(19|20)\d\d\b", clean(s))
    return int(m.group(0)) if m else 0


def number(s):
    m = re.search(r"\d[\d,.]*", clean(s))
    return float(m.group(0).replace(",", "")) if m and m.group(0).count(".") < 2 else 0


def parse(folder, target):
    read = lambda name: open("%s/%s.wiki" % (folder, name)).read()
    charts = {}

    def add(name, area, decade, rows):
        seen, unique = set(), []
        for a, t in rows:
            if t and (a.lower(), t.lower()) not in seen:
                seen.add((a.lower(), t.lower()))
                unique.append([a, t])
        if len(unique) >= 5:
            charts[name] = {"area": area, "decade": decade, "rows": unique}

    for d in (1950, 1960, 1970, 1980, 1990, 2000):  # ranked by sales in the decade
        for header, rows in tables(read("uk%d" % d)):
            a, t, y = column(header, "artist"), column(header, "album", "title"), column(header, "year", "released")
            if None not in (a, t, y):
                add("UK best-selling %ds" % d, "UK", d,
                    [(clean(r[a]), clean(r[t])) for r in rows if len(r) > max(a, t, y) and d <= year_of(r[y]) < d + 10])
    for d in (1950, 1960, 1970, 1980):  # ranked by weeks at number one
        weeks = collections.Counter()
        for y in range(max(d, 1956), d + 10):
            for header, rows in tables(read("us%d" % y)):
                t = [i for i, h in enumerate(header) if "album" in h]
                a = [i for i, h in enumerate(header) if "artist" in h]
                if "issue date" not in " ".join(header) and "date" not in " ".join(header):
                    continue
                for r in rows:
                    for i, j in zip(a, t):
                        if len(r) > max(i, j):
                            weeks[(clean(r[i]), clean(r[j]))] += 1
        add("US weeks at number one %ds" % d, "US", d, [k for k, _ in weeks.most_common()])
    sold = collections.defaultdict(list)
    for header, rows in tables(read("usyear")):
        y, a, t, s = column(header, "year"), column(header, "artist"), column(header, "album"), column(header, "sales", "copies", "units")
        if None not in (y, a, t):
            for r in rows:
                if len(r) > max(y, a, t):
                    year = year_of(r[y])
                    sold[year // 10 * 10].append((number(r[s]) if s is not None and len(r) > s else 0, clean(r[a]), clean(r[t])))
    for d in (1990, 2000):
        add("US best sellers by year %ds" % d, "US", d, [(a, t) for _, a, t in sorted(sold[d], key=lambda x: -x[0])][:100])
    top = collections.defaultdict(list)  # German year-end top three
    for line_year, body in re.findall(r"^\|[^\n]*?\b((?:19|20)\d\d)\b[^\n]*\n((?:\|(?!-)[^\n]*\n)+)", read("deyear"), flags=re.M):
        for cell in body.split("\n"):
            m = re.search(r"[–—] (''.*?'')", cell)
            if m:
                artist = clean(cell.split("|", 2)[-1].split("–")[0])
                artist = re.sub(r"^.*\|", "", artist).strip()
                top[int(line_year) // 10 * 10].append((artist, clean(m.group(1))))
    for d in (1960, 1970, 1980, 1990, 2000):
        add("DE year-end top three %ds" % d, "Germany", d, top[d])
    certified = collections.defaultdict(list)
    for header, rows in tables(read("deall")):
        y, a, t, s = column(header, "year"), column(header, "artist"), column(header, "title", "album"), column(header, "shipments")
        if None not in (y, a, t):
            for r in rows:
                if len(r) > max(y, a, t):
                    certified[year_of(r[y]) // 10 * 10].append((clean(r[a]), clean(r[t])))
    for d in (1970, 1980, 1990, 2000):
        add("DE certified million sellers %ds" % d, "Germany", d, certified[d])
    for name, area, label in (("br", "Brazil", "BR"), ("cl", "Chile", "CL"), ("world", "world", "World")):
        found = collections.defaultdict(dict)
        for header, rows in tables(read(name)):
            y, a, t = column(header, "rel", "year"), column(header, "artist"), column(header, "album")
            s = column(header, "reported sales", "certified sales", "claimed sales", "sales")
            if None in (y, a, t):
                continue
            for r in rows:
                if len(r) > max(y, a, t):
                    key = (clean(r[a]), clean(r[t]))
                    decade = year_of(r[y]) // 10 * 10
                    value = number(r[s]) if s is not None and len(r) > s else 0
                    found[decade][key] = max(value, found[decade].get(key, 0))
        for d, rows in found.items():
            if 1950 <= d <= 2000:
                add("%s best-selling %ds" % (label, d), area, d, sorted(rows, key=lambda k: -rows[k])[:100])
    json.dump(charts, open(target, "w"), ensure_ascii=False, indent=1)
    for name, c in sorted(charts.items()):
        print(len(c["rows"]), name, "|", " ; ".join("%s - %s" % tuple(r) for r in c["rows"][:4]))


if __name__ == "__main__":
    fetch(sys.argv[2]) if sys.argv[1] == "fetch" else parse(sys.argv[2], sys.argv[3])
