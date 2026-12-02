"""Emit the actual B checkpoint using one test-only observer on a disposable checkout."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess

PRODUCT = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
PRODUCT_TREE = "5b71ae298bc08717d7b29d53d8fe119cfc46f7d6"
FIXTURE_SHA = "06d35c868d52409f0a1f942f4c827c27caa96ebe197513729a7677118f669030"
FRAGMENT_SHA = "908580d35e5555bf5c0156d5871bf8432db248dd5ad3f1dfa1991191fc4efde1"
PLAYBACK = "src-tauri/src/playback.rs"
FIXTURE = "src-tauri/tests/fixtures/step-b-chapter-checkpoint.json"
TEST = "playback::tests::chapter_checkpoint_hydrates_only_the_selected_occurrence"
ANCHOR = b"        let (queue_after, session_after) = checkpoint.into_inner();\n"
COMMAND = ["cargo", "test", "--locked", "-p", "burrata", "--lib", TEST, "--", "--exact"]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def git(repo, *argv):
    return subprocess.check_output(["git", "-C", str(repo), *argv], timeout=60)


def insert_observer(source, fragment):
    require(digest(fragment) == FRAGMENT_SHA, "writer fragment digest")
    test_start = source.index(b"    fn chapter_checkpoint_hydrates_only_the_selected_occurrence()")
    test_end = source.index(b"\n    #[test]", test_start)
    fixture = source[test_start:test_end]
    require(fixture.count(ANCHOR) == 1, "unique writer callback insertion point")
    observer = b"".join(b"        " + line + b"\n" for line in fragment.splitlines())
    return source[:test_start] + fixture.replace(ANCHOR, ANCHOR + observer) + source[test_end:]


def validate_staging(repo, root):
    target = repo / "src-tauri/target"
    require((target / "debug/deps").is_dir(), "missing warm CI test target")
    require((repo / "dist/index.html").is_file()
            and (repo / "src-tauri/resources/mcp/server.cjs").is_file(),
            "stock frontend or MCP staging unavailable")
    require(all(shutil.disk_usage(path).free >= 6 * 1024**3 for path in (root, target)),
            "writer scratch or target reserve unavailable")
    require(not any(os.path.lexists(root / name) for name in ("writer", "checkpoint.json", "writer.log")),
            "writer staging already exists")
    return target


def capture(repo, root, source_env):
    target = validate_staging(repo, root)
    overlay = root / "writer"
    git(repo, "worktree", "add", "--detach", str(overlay), PRODUCT)
    try:
        require(git(overlay, "rev-parse", "HEAD", "HEAD^{tree}").decode().split() ==
                [PRODUCT, PRODUCT_TREE], "unexpected B writer source")
        for relative in ("dist", "src-tauri/resources"):
            built = repo / relative
            destination = overlay / relative
            require(not os.path.lexists(destination), "unexpected tracked writer staging path")
            destination.symlink_to(built, target_is_directory=True)
        source = overlay / PLAYBACK
        fragment = Path(__file__).with_name("writer-fragment.rs").read_bytes()
        fixture = (overlay / FIXTURE).read_bytes()
        require(digest(fixture) == FIXTURE_SHA, "writer input fixture digest")
        source.write_bytes(insert_observer(source.read_bytes(), fragment))
        require(git(overlay, "diff", "--name-only", "HEAD").decode().splitlines() == [PLAYBACK],
                "unexpected writer overlay changes")
        diff_sha = digest(git(overlay, "diff", "--binary", "--full-index", "HEAD", "--", PLAYBACK))
        checkpoint = root / "checkpoint.json"
        env = dict(source_env, CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never",
                   RUST_MIN_STACK="16777216", BURRATA_NATIVE_YOUTUBE_SEARCH="0",
                   BURRATA_DIRECT_YOUTUBE="0", BURRATA_BANDCAMP_PLAYBACK="0",
                   BURRATA_HELD_B_CHECKPOINT_OUT=str(checkpoint))
        log = root / "writer.log"
        with log.open("xb") as output:
            result = subprocess.run(COMMAND, cwd=overlay, env=env, stdout=output,
                                    stderr=subprocess.STDOUT, timeout=780, check=False)
        require(log.stat().st_size <= 8 * 1024 * 1024, "writer log exceeds bound")
        log_bytes = log.read_bytes()
        passes = re.findall(rb"(?m)^test " + re.escape(TEST.encode()) + rb" \.\.\. ok\r?$", log_bytes)
        require(result.returncode == 0 and len(passes) == 1, "focused B writer failed")
        with checkpoint.open("rb") as stream:
            raw = stream.read(64 * 1024 + 1)
        require(0 < len(raw) <= 64 * 1024, "writer checkpoint exceeds bound")
        require(set(json.loads(raw)) == {"queue", "session"}, "writer did not emit split checkpoint")
        return raw, {
            "sourceCommit": PRODUCT, "sourceTree": PRODUCT_TREE, "fixtureSha256": FIXTURE_SHA,
            "fragmentSha256": FRAGMENT_SHA, "overlayDiffSha256": diff_sha, "argv": COMMAND,
            "exitCode": result.returncode, "namedPassCount": len(passes), "logSha256": digest(log_bytes),
            "checkpointSha256": digest(raw), "checkpointBytes": len(raw),
        }
    finally:
        git(repo, "worktree", "remove", "--force", str(overlay))
