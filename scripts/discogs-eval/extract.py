#!/usr/bin/env python3
"""Stream a Discogs releases dump into one 12-byte record per release that has a master.

The dump (about 11 GB packed) is never stored. A dropped connection continues with an HTTP Range
request into the same in-memory decompressor. A killed process starts over: gzip cannot resume.
Run at low priority, for example:
  systemd-run --user --scope -p MemoryMax=1500M -p CPUQuota=100% nice -n 19 \
      python3 extract.py --month 20261201 --out DIR
Record: master id u32, year u16 (0 unknown), country u16 (index into meta.json), format bits u16, genre bits u16.
"""
import argparse, collections, json, os, re, struct, subprocess, time, urllib.request, zlib

AGENT = "discogs-dump-eval/1.0"
BITS = ["Album", "LP", "Single", "EP", "Compilation", "Reissue", "Repress", "Remastered", "Promo",
        "Unofficial Release", "Club Edition", "Test Pressing", "Mini-Album", "box", "file", "Sampler"]
GENRES = ["Rock", "Electronic", "Pop", "Folk, World, &amp; Country", "Jazz", "Funk / Soul", "Classical",
          "Hip Hop", "Latin", "Stage &amp; Screen", "Reggae", "Blues", "Non-Music", "Children's", "Brass &amp; Military"]
bit = {n.encode(): 1 << i for i, n in enumerate(BITS)}
gbit = {n.encode(): 1 << i for i, n in enumerate(GENRES)}
MASTER = re.compile(rb"<master_id[^>]*>(\d+)</master_id>")
RELEASED = re.compile(rb"<released>(\d{4})")
COUNTRY = re.compile(rb"<country>([^<]*)</country>")
FORMAT = re.compile(rb'<format name="([^"]*)"')
DESC = re.compile(rb"<description>([^<]*)</description>")
GENRE = re.compile(rb"<genre>([^<]*)</genre>")
REC = struct.Struct("<IHHHH")


def measuring():
    """Another agent is timing something: stand still."""
    out = subprocess.run(["pgrep", "-af", r"turn\.sh.*(perf|bench|measure)"], capture_output=True, text=True)
    return bool(out.stdout.strip())


def parse(block, countries, stats):
    stats["releases"] += 1
    y = RELEASED.search(block)
    year = int(y.group(1)) if y else 0
    if not 1880 <= year <= 2030:
        year = 0
    c = COUNTRY.search(block)
    country = c.group(1).decode() if c else ""
    m = MASTER.search(block)
    decade = str(year // 10 * 10) if year else "unknown"
    stats["dated:" + decade] += 1
    if not m or m.group(1) == b"0":
        stats["nomaster:" + decade] += 1
        return None
    if country:
        stats["country:" + decade] += 1
    flags = 0
    a, b = block.find(b"<formats>"), block.find(b"</formats>")
    formats = block[a:b] if a >= 0 else b""
    for name in FORMAT.findall(formats):
        if name in (b"Box Set", b"All Media"):
            flags |= bit[b"box"]
        elif name == b"File":
            flags |= bit[b"file"]
    for d in DESC.findall(formats):
        flags |= bit.get(d, 0)
    genres = 0
    for g in GENRE.findall(block):
        genres |= gbit.get(g, 0)
    index = countries.setdefault(country, len(countries))
    return REC.pack(int(m.group(1)), year, index, flags, genres)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--month", default="20261201")
    p.add_argument("--out", required=True)
    p.add_argument("--limit-mb", type=int, default=0, help="stop early (trial runs)")
    args = p.parse_args()
    url = ("https://data.discogs.com/?download=data%%2F%s%%2Fdiscogs_%s_releases.xml.gz"
           % (args.month[:4], args.month))
    os.makedirs(args.out, exist_ok=True)
    z = zlib.decompressobj(16 + zlib.MAX_WBITS)
    countries, stats = {"": 0}, collections.Counter()
    offset, size, tail, failures, mark, paused = 0, None, b"", 0, 0, 0.0
    start = time.time()

    def checkpoint(done=False):
        meta = {"month": args.month, "offset": offset, "size": size, "done": done, "stats": stats,
                "countries": sorted(countries, key=countries.get), "bits": BITS, "genres": GENRES,
                "seconds": round(time.time() - start), "paused": round(paused), "retries": failures}
        with open(args.out + "/meta.tmp", "w") as f:
            json.dump(meta, f)
        os.replace(args.out + "/meta.tmp", args.out + "/meta.json")

    with open(args.out + "/records.bin", "wb") as out:
        while size is None or offset < size:
            try:
                request = urllib.request.Request(url, headers={"User-Agent": AGENT, "Range": "bytes=%d-" % offset})
                with urllib.request.urlopen(request, timeout=60) as response:
                    if response.status != 206:
                        raise RuntimeError("server ignored Range")
                    size = int(response.headers["Content-Range"].rsplit("/", 1)[1])
                    while True:
                        data = response.read(1 << 20)
                        if not data:
                            break
                        offset += len(data)
                        while data:
                            text = z.decompress(data, 8 << 20)
                            data = z.unconsumed_tail
                            blocks = (tail + text).split(b"</release>")
                            tail = blocks.pop()
                            for block in blocks:
                                record = parse(block, countries, stats)
                                if record:
                                    out.write(record)
                            if z.eof:  # a further gzip member, if any
                                data, z = z.unused_data, zlib.decompressobj(16 + zlib.MAX_WBITS)
                                if not data:
                                    break
                        if offset - mark >= 256 << 20:
                            mark = offset
                            out.flush()
                            checkpoint()
                            print("%d/%d MB, %d releases, %ds" % (offset >> 20, size >> 20, stats["releases"],
                                                                time.time() - start), flush=True)
                            # The connection may drop while waiting; the next request continues at offset.
                            while measuring():
                                time.sleep(20)
                                paused += 20
                        if args.limit_mb and offset >= args.limit_mb << 20:
                            checkpoint()
                            return
            except Exception as error:
                failures += 1
                print("retry at", offset, error, flush=True)
                if failures > 50:
                    raise
                time.sleep(15)
    if b"</releases>" not in tail:
        raise SystemExit("the dump ended early")
    checkpoint(done=True)
    print("done", stats["releases"], offset, round(time.time() - start))


if __name__ == "__main__":
    main()
