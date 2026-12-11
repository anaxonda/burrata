#!/usr/bin/env python3
"""The daemon tarball layout carries the web UI, tools and YouTube provider."""
import importlib.util
import pathlib
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("package_daemon", ROOT / "scripts/release/package-daemon.py")
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)
TARGET = "x86_64-unknown-linux-gnu"


def write(path, text="x"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


def fixture(root):
    for tool in ["yt-dlp", "node", "ffmpeg", "ffprobe", "fpcalc", "burrata-mcp", "burrata-recognize"]:
        write(root / "res/tools" / TARGET / tool).chmod(0o755)
    write(root / "res/tools" / TARGET / "YT_DLP_LICENSE.txt")
    write(root / "res/tools" / TARGET / "LOCKED_TOOLS.json", "{}")
    write(root / "res/tools" / TARGET / "LICENSE")
    bgutil = root / "res/youtube-support/bgutil"
    write(bgutil / "server/build/main.js")
    write(bgutil / "plugin/yt_dlp_plugins/x.py")
    write(root / "dist/index.html")
    write(root / "dist/assets/app.js")
    write(root / "bin/burrata-daemon").chmod(0o755)
    write(root / "bin/burrata-cli").chmod(0o755)
    write(root / "docs/daemon.md")
    return root


def run(root):
    return package.assemble(
        root / "out",
        [root / "bin/burrata-daemon", root / "bin/burrata-cli"],
        [root / "docs/daemon.md"],
        root / "dist",
        root / "res",
        TARGET,
    )


with tempfile.TemporaryDirectory() as temp:
    root = fixture(pathlib.Path(temp))
    out = run(root)
    for expected in [
        "burrata-daemon",
        "burrata-cli",
        "daemon.md",
        "web/index.html",
        "web/assets/app.js",
        "tools/yt-dlp",
        "tools/node",
        "tools/ffmpeg",
        "tools/ffprobe",
        "tools/fpcalc",
        "tools/YT_DLP_LICENSE.txt",
        "tools/LOCKED_TOOLS.json",
        "youtube-support/bgutil/server/build/main.js",
        "youtube-support/bgutil/plugin/yt_dlp_plugins/x.py",
    ]:
        assert (out / expected).exists(), expected
    for desktop_only in ["tools/burrata-mcp", "tools/burrata-recognize"]:
        assert not (out / desktop_only).exists(), desktop_only
    assert (out / "tools/node").stat().st_mode & 0o111

for missing, label in [
    ("res/tools/" + TARGET + "/node", "node"),
    ("res/youtube-support/bgutil/server/build/main.js", "bgutil"),
    ("dist/index.html", "web ui"),
]:
    with tempfile.TemporaryDirectory() as temp:
        root = fixture(pathlib.Path(temp))
        (root / missing).unlink()
        try:
            run(root)
        except SystemExit as error:
            assert "package-daemon" in str(error), label
        else:
            raise AssertionError(f"packaging must fail without {label}")
print("daemon packaging layout ok")
