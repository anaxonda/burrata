#!/usr/bin/env python3
"""Assemble the headless daemon tarball directory.

Layout (everything the daemon finds next to its executable):

  burrata-daemon, burrata-cli, burrata-daemon.service, daemon.md, LICENSE
  web/                       the built web UI (`dist`), served by default
  tools/                     yt-dlp, node, ffmpeg, ffprobe, fpcalc + licenses
  youtube-support/bgutil/    BgUtils token-provider server and yt-dlp plugin

The tool and provider files are the ones the desktop installers bundle
(`src-tauri/resources`), so the headless daemon plays and downloads from
YouTube the same way.
"""
import argparse
import pathlib
import shutil
import sys

REQUIRED_TOOLS = ["yt-dlp", "node", "ffmpeg", "ffprobe"]
OPTIONAL_TOOLS = ["fpcalc"]
# Plain files next to the tools that carry their licenses and lock records.
NOTICE_SUFFIXES = (".txt", ".md", ".json")
NOTICE_NAMES = {"LICENSE"}
REQUIRED_PROVIDER_FILES = ["server/build/main.js", "plugin/yt_dlp_plugins"]


def fail(message):
    raise SystemExit(f"package-daemon: {message}")


def assemble(destination, binaries, files, dist, resources, target, exe_suffix=""):
    destination = pathlib.Path(destination)
    resources = pathlib.Path(resources)
    dist = pathlib.Path(dist)
    destination.mkdir(parents=True, exist_ok=True)
    for binary in binaries:
        source = pathlib.Path(binary)
        if not source.is_file():
            fail(f"missing binary {source}")
        shutil.copy2(source, destination / source.name)
    for file in files:
        source = pathlib.Path(file)
        if not source.is_file():
            fail(f"missing file {source}")
        shutil.copy2(source, destination / source.name)
    if not (dist / "index.html").is_file():
        fail(f"the built web UI is missing ({dist}/index.html); run npm run build")
    shutil.copytree(dist, destination / "web", symlinks=False)
    tools_source = resources / "tools" / target
    tools = destination / "tools"
    tools.mkdir()
    for name in REQUIRED_TOOLS + OPTIONAL_TOOLS:
        source = tools_source / (name + exe_suffix)
        if not source.is_file():
            if name in REQUIRED_TOOLS:
                fail(f"missing bundled tool {source}")
            continue
        shutil.copy2(source, tools / source.name)
    for source in sorted(tools_source.iterdir()):
        if source.is_file() and (source.suffix in NOTICE_SUFFIXES or source.name in NOTICE_NAMES):
            shutil.copy2(source, tools / source.name)
    provider = resources / "youtube-support" / "bgutil"
    for required in REQUIRED_PROVIDER_FILES:
        if not (provider / required).exists():
            fail(f"missing BgUtils provider file {provider / required}")
    shutil.copytree(provider, destination / "youtube-support" / "bgutil", symlinks=False)
    return destination


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--destination", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--dist", default="dist")
    parser.add_argument("--resources", default="src-tauri/resources")
    parser.add_argument("--binary", action="append", default=[], required=True)
    parser.add_argument("--file", action="append", default=[])
    args = parser.parse_args(argv)
    assemble(args.destination, args.binary, args.file, args.dist, args.resources, args.target)
    print(f"Assembled {args.destination}")


if __name__ == "__main__":
    sys.exit(main())
