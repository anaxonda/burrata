"""Import the pinned synthetic fixture into a fresh private wrapper stage."""
import argparse
import os
from pathlib import Path
import shutil
import stat
import tempfile

from prepare import seed

APP_PROFILE = "org.burrata.discovery"
RUNTIME_MUSIC = Path("/fixture/track-info")


def owned_directory(path):
    if not path.is_absolute() or path.resolve(strict=True) != path:
        raise ValueError(f"expected canonical absolute directory: {path}")
    info = path.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid():
        raise ValueError(f"expected an owned directory: {path}")
    return path


def validate_stage(stage):
    owned_directory(stage)
    if os.geteuid() == 0 or stat.S_IMODE(stage.stat().st_mode) != 0o700:
        raise ValueError("expected a non-root wrapper stage with mode 0700")


def unlock_denied(music):
    denied = music / "denied"
    if os.path.lexists(denied):
        owned_directory(denied).chmod(0o700)


def import_stage(stage):
    validate_stage(stage)
    fixture = owned_directory(stage / "fixture")
    data = owned_directory(stage / "state" / "data")
    media, profile = fixture / "track-info", data / APP_PROFILE
    for target in (media, profile):
        if os.path.lexists(target):
            raise FileExistsError(target)

    with tempfile.TemporaryDirectory(prefix=".track-info-import-", dir=stage) as scratch:
        moved_media = False
        try:
            root = seed(Path(scratch), RUNTIME_MUSIC)
            (root / "music").rename(media)
            moved_media = True
            (root / "profile").rename(profile)
        except BaseException:
            if moved_media:
                unlock_denied(media)
                shutil.rmtree(media)
            raise
        finally:
            for root in Path(scratch).glob("private-track-info-*"):
                unlock_denied(root / "music")


def restore_cleanup_access(stage):
    validate_stage(stage)
    unlock_denied(stage / "fixture" / "track-info")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("import", "cleanup"))
    parser.add_argument("stage", type=Path)
    args = parser.parse_args()
    operation = import_stage if args.operation == "import" else restore_cleanup_access
    operation(args.stage)
