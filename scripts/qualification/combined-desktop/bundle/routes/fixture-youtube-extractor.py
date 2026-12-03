#!/usr/bin/python3 -I
"""Exact, offline substitute for a reviewed private ytDlpPath override."""
import json
import re
import sys

BASE = ["--ignore-config", "--no-plugin-dirs", "--no-remote-components",
        "--no-js-runtimes", "--no-color"]
QUERY = "Synthetic Description Fixture"
RESULTS = "https://www.youtube.com/results?search_query=Synthetic+Description+Fixture"
WATCH = "https://www.youtube.com/watch?v="
GOOD, MALFORMED, WRONG = "FixtureA_01", "FixtureB_02", "FixtureC_03"
TITLES = ("Synthetic description ready", "Synthetic malformed description", "Synthetic mismatched description")
TEXT = "<b>Literal fixture markup</b>\n" + "\n".join(["Synthetic description line"] * 12)
VIDEO_PRINT = 'video:["video",%(.{id,_type,extractor,playlist_index,description})j]'
PLAYLIST_PRINT = 'playlist:["playlist"]'
DESCRIPTION = ["--no-warnings", "--simulate", "--no-playlist", "--skip-download",
               "--print", VIDEO_PRINT, "--print", PLAYLIST_PRINT, "--"]


def output(args):
    if args[:len(BASE)] != BASE:
        return None
    tail = args[len(BASE):]
    if (len(tail) == 9 and tail[:4] == ["--flat-playlist", "--playlist-start", "1", "--playlist-end"]
            and re.fullmatch(r"(?:[1-9]|[12][0-9]|30)", tail[4])
            and tail[5:] == ["--dump-single-json", "--skip-download", "--", RESULTS]):
        entries = [
            {"id": video_id, "title": title, "artist": "Synthetic performer",
             "duration": 150, "webpage_url": WATCH + video_id, "url": WATCH + video_id}
            for video_id, title in zip((GOOD, MALFORMED, WRONG), TITLES, strict=True)
        ]
        return json.dumps({"entries": entries[:int(tail[4])]})
    if len(tail) != len(DESCRIPTION) + 1 or tail[:-1] != DESCRIPTION:
        return None
    if tail[-1] == WATCH + MALFORMED:
        return '["video",'
    if tail[-1] == WATCH + WRONG:
        return json.dumps(["video", {"id":GOOD, "extractor":"youtube", "description":"Other video decoy"}])
    if tail[-1] == WATCH + GOOD:
        return json.dumps(["video", {"id":GOOD, "extractor":"youtube", "description":TEXT}])
    return None


if __name__ == "__main__":
    response = output(sys.argv[1:])
    if response is None:
        raise SystemExit(2)
    print(response)
