"""Private worker. The cgroup supervisor must authorize startup via its handshake."""
from contextlib import contextmanager
import json
from pathlib import Path
import sys
import time

import adapter


def main(root, label, executable, harness_path):
    deadline = time.monotonic() + 8
    while not (root / "go").is_file():
        if time.monotonic() >= deadline:
            return 1
        time.sleep(0.05)
    harness = adapter.load_harness(harness_path)

    @contextmanager
    def private_runtime():
        home = root / "runtime-home"
        (home / "tmp").mkdir(parents=True)
        data = home / "appdata"
        data.mkdir()
        env = harness.platform_environment(home, data)
        harness.start_linux_audio(env, root)
        harness.start_headless_weston(env, root)
        # Outer coordinator, not this process, proves cgroup teardown.
        yield root, env

    result = adapter.sample(harness, adapter.ARMS[label], executable, private_runtime(), native_phases=False)
    result.pop("cleanup")
    target = root / "result.tmp"
    with target.open("x") as stream:
        json.dump(result, stream, allow_nan=False)
    target.rename(root / "result.json")
    return 0


if __name__ == "__main__":
    directory, arm, elf, source = sys.argv[1:]
    raise SystemExit(main(Path(directory), arm, Path(elf), Path(source)))
