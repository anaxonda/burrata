"""Verify the exact hosted-only DEB archive on its opened descriptor."""
import json
import re
import sys
from pathlib import Path

from deb_zip import hash_stream, member, zip_file

RUN = 47217375084
WORKFLOW = 383929454
PRODUCER = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
PRODUCT = "ad043f60dbf4db211c30eed909511eb315ee4752"
TREE = "e4b4d7531e842a2689d1c7307e743abea9296417"
ARTIFACT = 15783595000
SIZE = 265502406
DIGEST = "ea850a3dedd8a522ad72ff54611db10ae6ebdfc80fbaf92f2101360bd84a3684"


def check(run, artifact):
    expected_run = dict(id=RUN, workflow_id=WORKFLOW, head_sha=PRODUCER, head_branch="main",
                        event="workflow_dispatch", run_attempt=1, status="completed", conclusion="success")
    expected_artifact = dict(id=ARTIFACT, name=f"native-playback-deb-{PRODUCT}", expired=False,
                             size_in_bytes=SIZE, digest=f"sha256:{DIGEST}")
    for actual, expected in (
        (run, expected_run), (artifact, expected_artifact),
        (artifact["workflow_run"], dict(id=RUN, head_sha=PRODUCER, head_branch="main")),
    ):
        if any(actual.get(key) != value for key, value in expected.items()):
            raise ValueError("Exact DEB producer and archive identity required")


def extract(archive, output):
    with zip_file(archive, SIZE, DIGEST) as zipped:
        names = zipped.namelist()
        if len(names) != 1 or re.fullmatch(r"(?i)burrata_0\.1\.66_amd64\.deb", names[0]) is None:
            raise ValueError("Expected exact single DEB archive member")
        item = member(zipped, names[0], 400 * 1024**2)
        with zipped.open(item) as source, output.open("xb") as dest:
            digest = hash_stream(source, item.file_size, dest)
        return dict(member=names[0], bytes=item.file_size, sha256=digest)


if __name__ == "__main__":
    action, run, artifact, *rest = sys.argv[1:]
    check(json.loads(Path(run).read_bytes()), json.loads(Path(artifact).read_bytes()))
    if action == "extract" and len(rest) == 2:
        print(json.dumps(extract(*map(Path, rest)), sort_keys=True))
    elif action != "metadata" or rest:
        raise SystemExit("Expected metadata or extract")
