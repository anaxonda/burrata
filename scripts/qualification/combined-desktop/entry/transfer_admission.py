"""Reject unapproved producer identity or artifact metadata before transfer."""
import json
from pathlib import Path
import sys

RUN = 47217375084
HEAD = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
PRODUCT = "ad043f60dbf4db211c30eed909511eb315ee4752"
TREE = "e4b4d7531e842a2689d1c7307e743abea9296417"


def check(config, run, artifact):
    pin = config["provenance"]
    expected_pin = dict(producerRun=RUN, producerHead=HEAD, producerWorkflow=383929454,
                        productSha=PRODUCT, productTree=TREE)
    expected_run = dict(id=RUN, head_sha=HEAD, workflow_id=383929454, head_branch="main",
                        event="workflow_dispatch", run_attempt=1, status="completed", conclusion="success")
    expected_artifact = dict(id=pin["artifactId"], name=f"burrata-linux-x64-{PRODUCT}", expired=False,
                             size_in_bytes=pin["zipBytes"], digest=f"sha256:{pin['zipSha256']}")
    for actual, expected in ((pin, expected_pin), (run, expected_run), (artifact, expected_artifact),
                             (artifact["workflow_run"], {"id": RUN, "head_sha": HEAD, "head_branch": "main"})):
        if any(actual.get(key) != value for key, value in expected.items()):
            raise ValueError("Producer transfer provenance mismatch")


if __name__ == "__main__":
    check(*(json.loads(Path(path).read_text()) for path in sys.argv[1:]))
