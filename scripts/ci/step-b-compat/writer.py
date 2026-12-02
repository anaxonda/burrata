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
MINIMUM_BYTES = 6 * 1024**3
COMMAND = ["cargo", "test", "--locked", "-p", "burrata", "--lib", TEST, "--", "--exact"]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def git(repo, *argv):
    return subprocess.check_output(["git", "-C", str(repo), *argv], stderr=subprocess.PIPE, timeout=60)


def insert_observer(source, fragment):
    require(digest(fragment) == FRAGMENT_SHA, "writer fragment digest")
    test_start = source.index(b"    fn chapter_checkpoint_hydrates_only_the_selected_occurrence()")
    test_end = source.index(b"\n    #[test]", test_start)
    fixture = source[test_start:test_end]
    require(fixture.count(ANCHOR) == 1, "unique writer callback insertion point")
    observer = b"".join(b"        " + line + b"\n" for line in fragment.splitlines())
    return source[:test_start] + fixture.replace(ANCHOR, ANCHOR + observer) + source[test_end:]


class WriterStageError(ValueError):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def gate(condition, code):
    if not condition:
        raise WriterStageError(code)


def stock_test_binary(repo, target, stock_log):
    try:
        with stock_log.open("rb") as stream:
            raw = stream.read(8 * 1024 * 1024 + 1)
    except OSError as error:
        raise WriterStageError("stock-app-log-unavailable") from error
    gate(0 < len(raw) <= 8 * 1024 * 1024, "stock-app-log-bound")
    # Cargo versions place test executables in either layout. Use the exact
    # path the authenticated stock suite executed, never glob a cache directory.
    matches = re.findall(
        rb"(?m)^ +Running unittests src/lib\.rs \("
        rb"(src-tauri/target/debug/(?:deps|build/burrata/[0-9a-f]+/out)/burrata_lib-[0-9a-f]+)\)\r?$",
        raw,
    )
    gate(len(matches) == 1, "stock-app-test-path-unavailable")
    candidate = repo / matches[0].decode("ascii")
    gate(candidate.resolve().is_relative_to(target.resolve())
         and candidate.is_file() and os.access(candidate, os.X_OK), "stock-app-test-binary-unavailable")
    return "build-out" if "/out/" in matches[0].decode("ascii") else "deps"


def validate_staging(repo, root, stock_log, diagnostic):
    target = repo / "src-tauri/target"
    gate(target.is_dir(), "warm-target-unavailable")
    diagnostic["stockTestLayout"] = stock_test_binary(repo, target, stock_log)
    gate((repo / "dist/index.html").is_file(), "frontend-unavailable")
    gate((repo / "src-tauri/resources/mcp/server.cjs").is_file(), "mcp-resource-unavailable")
    diagnostic["minimumBytes"] = MINIMUM_BYTES
    diagnostic["scratchFreeBytes"] = shutil.disk_usage(root).free
    diagnostic["targetFreeBytes"] = shutil.disk_usage(target).free
    gate(min(diagnostic["scratchFreeBytes"], diagnostic["targetFreeBytes"]) >= MINIMUM_BYTES,
         "writer-space-below-reserve")
    gate(not any(os.path.lexists(root / name) for name in ("writer", "checkpoint.json", "writer.log")),
         "writer-staging-collision")
    return target


def capture(repo, root, source_env, stock_log, diagnostic):
    target = validate_staging(repo, root, stock_log, diagnostic)
    diagnostic["phase"] = "worktree"
    overlay = root / "writer"
    git(repo, "worktree", "add", "--detach", str(overlay), PRODUCT)
    try:
        gate(git(overlay, "rev-parse", "HEAD", "HEAD^{tree}").decode().split() ==
             [PRODUCT, PRODUCT_TREE], "writer-source-identity")
        for relative in ("dist", "src-tauri/resources"):
            built = repo / relative
            destination = overlay / relative
            gate(not os.path.lexists(destination), "overlay-staging-collision")
            destination.symlink_to(built, target_is_directory=True)
        diagnostic["phase"] = "observer"
        source = overlay / PLAYBACK
        fragment = Path(__file__).with_name("writer-fragment.rs").read_bytes()
        fixture = (overlay / FIXTURE).read_bytes()
        gate(digest(fixture) == FIXTURE_SHA, "writer-fixture-digest")
        try:
            observed = insert_observer(source.read_bytes(), fragment)
        except ValueError as error:
            raise WriterStageError("observer-insertion-invalid") from error
        source.write_bytes(observed)
        gate(git(overlay, "diff", "--name-only", "HEAD").decode().splitlines() == [PLAYBACK],
             "writer-overlay-paths")
        diff_sha = digest(git(overlay, "diff", "--binary", "--full-index", "HEAD", "--", PLAYBACK))
        checkpoint = root / "checkpoint.json"
        env = dict(source_env, CARGO_TARGET_DIR=str(target), CARGO_TERM_COLOR="never",
                   RUST_MIN_STACK="16777216", BURRATA_NATIVE_YOUTUBE_SEARCH="0",
                   BURRATA_DIRECT_YOUTUBE="0", BURRATA_BANDCAMP_PLAYBACK="0",
                   BURRATA_HELD_B_CHECKPOINT_OUT=str(checkpoint))
        diagnostic["phase"] = "compile-and-test"
        log = root / "writer.log"
        with log.open("xb") as output:
            result = subprocess.run(COMMAND, cwd=overlay, env=env, stdout=output,
                                    stderr=subprocess.STDOUT, timeout=780, check=False)
        diagnostic["testExitCode"] = result.returncode
        gate(log.stat().st_size <= 8 * 1024 * 1024, "writer-log-bound")
        log_bytes = log.read_bytes()
        passes = re.findall(rb"(?m)^test " + re.escape(TEST.encode()) + rb" \.\.\. ok\r?$", log_bytes)
        diagnostic["namedPassCount"] = len(passes)
        gate(result.returncode == 0 and len(passes) == 1, "writer-test-failed")
        diagnostic["phase"] = "checkpoint"
        with checkpoint.open("rb") as stream:
            raw = stream.read(64 * 1024 + 1)
        gate(0 < len(raw) <= 64 * 1024, "checkpoint-bound")
        gate(set(json.loads(raw)) == {"queue", "session"}, "checkpoint-split-shape")
        return raw, {
            "sourceCommit": PRODUCT, "sourceTree": PRODUCT_TREE, "fixtureSha256": FIXTURE_SHA,
            "fragmentSha256": FRAGMENT_SHA, "overlayDiffSha256": diff_sha, "argv": COMMAND,
            "exitCode": result.returncode, "namedPassCount": len(passes), "logSha256": digest(log_bytes),
            "checkpointSha256": digest(raw), "checkpointBytes": len(raw),
        }
    finally:
        try:
            git(repo, "worktree", "remove", "--force", str(overlay))
        except (OSError, subprocess.SubprocessError) as error:
            raise WriterStageError("writer-worktree-cleanup-unverified") from error
