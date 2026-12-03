"""Read one app-owned WebView PNG and project only fixed synthetic OCR findings."""
import base64
import http.client
import json
import re
import struct
import subprocess

PNG_LIMIT = 8 * 1024 * 1024
WIRE_LIMIT = ((PNG_LIMIT + 2) // 3) * 4 + 4096
ALPHA = "alpha synthetic retry"
ZULU = "zulu synthetic saved"


def capture(port, token):
    assert type(port) is int and 0 < port <= 65535
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=8)
    try:
        connection.request("POST", "/automation/call",
                           body='{"name":"capture_main_ui","arguments":{}}',
                           headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
        with connection.getresponse() as response:
            assert response.status == 200
            payload = response.read(WIRE_LIMIT + 1)
            assert len(payload) <= WIRE_LIMIT
        result = json.loads(payload)
        assert result["isError"] is False
        items = result["content"]
        assert type(items) is list and len(items) == 1
        item = items[0]
        assert item["type"] == "image" and item["mimeType"] == "image/png"
        png = base64.b64decode(item["data"], validate=True)
        assert 24 <= len(png) <= PNG_LIMIT and png[:16] == b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR"
        width, height = struct.unpack(">II", png[16:24])
        assert 0 < width <= 3840 and 0 < height <= 2160
        geometry = result["structuredContent"]["result"]
        assert (geometry["width"], geometry["height"]) == (width, height)
        return png
    finally:
        connection.close()


def classify_tsv(data):
    assert len(data) <= 256 * 1024
    groups = {}
    for line in data.decode("utf-8").splitlines()[1:]:
        cols = line.split("\t", 11)
        if len(cols) != 12 or cols[0] != "5" or not cols[-1].strip():
            continue
        xy = tuple(int(value) for value in cols[6:10])
        assert all(0 <= value <= 4096 for value in xy)
        groups.setdefault(tuple(cols[1:5]), []).append((xy, cols[-1]))
        assert len(groups) <= 1024

    lines = []
    for words in groups.values():
        words.sort(key=lambda item: item[0][0])
        value = " ".join(" ".join(word.casefold() for _, word in words).split())
        lines.append((min(xy[1] for xy, _ in words), min(xy[0] for xy, _ in words), value))
    lines.sort()
    titles = {name: [(top, left) for top, left, value in lines if value == name] for name in (ALPHA, ZULU)}

    def attached(title, pattern):
        if len(titles[title]) != 1 or any(len(items) != 1 for items in titles.values()):
            return False
        top, left = titles[title][0]
        next_row = min((y for matches in titles.values() for y, _ in matches if y > top), default=2161)
        return any(top < y < min(top + 160, next_row) and abs(x - left) <= 60
                   and re.fullmatch(pattern, value) for y, x, value in lines)

    return {"activeTitle": len(titles[ALPHA]) == 1, "completedTitle": len(titles[ZULU]) == 1,
            "activeText37": attached(ALPHA, r"downloading\s*[·•.°-]?\s*37\s*%"),
            "completedText": attached(ZULU, r"saved to library")}


def observe(port, token):
    png = capture(port, token)
    result = subprocess.run(
        ["/usr/bin/tesseract", "stdin", "stdout", "-l", "eng", "--psm", "6", "tsv"],
        input=png, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=12,
        env={"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": "/state/home",
             "TESSDATA_PREFIX": "/usr/share/tessdata", "OMP_THREAD_LIMIT": "1"})
    assert result.returncode == 0
    return {"outcome": "checked", **classify_tsv(result.stdout)}
