"""Host-side staging and once-only insertion for the private Downloads wrapper."""
import hashlib
import os
from pathlib import Path
import stat
import sys
import time

SOURCE = Path(__file__).resolve().parent
PINS = {"fixture-seed.py": "779e4a331213e371fd3f1244ca8054c07de61eb7fa0a5b0ad809b8f62167ce70"}


def checked(name):
    path = SOURCE / name
    raw = path.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == PINS[name]
    return path, raw


def seed_module():
    from types import ModuleType
    path, raw = checked("fixture-seed.py")
    module = ModuleType("rehearse")
    module.__file__ = str(path)
    sys.modules[module.__name__] = module
    exec(compile(raw, str(path), "exec"), module.__dict__)
    return module


def insert_when_ready(stage, seed):
    runtime = stage / "state/runtime"
    request = runtime / "downloads-insert-ready"
    result = runtime / "downloads-insert-result"
    until = time.monotonic() + 95
    while time.monotonic() < until:
        try:
            fd = os.open(request, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
        except FileNotFoundError:
            time.sleep(.05)
            continue
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            assert stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
            assert stat.S_IMODE(info.st_mode) == 0o600 and info.st_nlink == 1
            assert stream.read(64) == b"exact-listener-and-idle-queue\n"
        verdict = b"inserted\n"
        try:
            seed.insert_job(stage)
        except Exception:
            verdict = b"rejected\n"
        temporary = runtime / "downloads-insert-result.pending"
        with os.fdopen(os.open(temporary, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as stream:
            stream.write(verdict)
        temporary.replace(result)
        return verdict == b"inserted\n"
    return False


def main():
    action, target = sys.argv[1:]
    stage = Path(target)
    seed = seed_module()
    if action == "seed":
        import toast_packaged_acceptance as toast
        toast.SEEDER = SOURCE / "fixture-seed.py"
        toast.SEED_DIGEST = PINS["fixture-seed.py"]
        toast.seed(stage, "8c7cd58")
        return True
    assert action == "insert-on-ready"
    return insert_when_ready(stage, seed)


if __name__ == "__main__":
    try:
        ok = main()
    except Exception:
        ok = False
    raise SystemExit(0 if ok else 1)
