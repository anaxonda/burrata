"""Project metadata for the one approved producer without reading archive bytes."""
import json
import re
import subprocess

RUN = 47191042340
WORKFLOW = 383929454
EXECUTION = "e26703b194c6b28a04cdb8edf01fc36f49db3300"
PRODUCT = "bdc1de64e03d770214338cc7bcd04fb7a6e973c3"
REPO = "anaxonda/burrata"
LINUX_JOB = "build (x86_64-unknown-linux-gnu, ubuntu-22.04, deb,rpm,appimage, linux-x64)"
RPM_JOB = "rpm-installed / installed-rpm"
EXPECTED = {"prepare": "success", LINUX_JOB: "success", RPM_JOB: "success",
            "extension": "skipped", "draft": "skipped"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def project(run, jobs, artifacts):
    expected = {"id": RUN, "workflow_id": WORKFLOW, "head_sha": EXECUTION, "head_branch": "main",
                "event": "workflow_dispatch", "run_attempt": 1, "status": "completed", "conclusion": "success"}
    require(all(run.get(key) == value for key, value in expected.items()), "Wrong or unsuccessful original producer")
    require(len(jobs) == len(EXPECTED) and {job["name"] for job in jobs} == EXPECTED.keys(),
            "Unexpected producer job coverage")
    by_name = {job["name"]: job for job in jobs}
    for name, conclusion in EXPECTED.items():
        require(by_name[name]["status"] == "completed" and by_name[name]["conclusion"] == conclusion,
                "Producer job conclusion")
    required_steps = {
        LINUX_JOB: ("Smoke-test the installed desktop artifact",
                    "Smoke-test the AppImage launcher and bundled Native audio"),
        RPM_JOB: ("Verify exact downloaded RPM inventory",
                  "Install, verify and play the actual RPM as a nonroot user"),
    }
    for name, labels in required_steps.items():
        good = {step["name"] for step in by_name[name]["steps"] if step["conclusion"] == "success"}
        require(set(labels) <= good, "Missing installed smoke step")
    inventory = []
    for prefix in ("burrata-linux-x64", "smoke-evidence-linux-x64", "burrata-rpm-smoke"):
        name = f"{prefix}-{PRODUCT}"
        choices = [artifact for artifact in artifacts if artifact["name"] == name]
        require(len(choices) == 1, "Missing or ambiguous expected artifact")
        artifact = choices[0]
        linked = artifact["workflow_run"]
        require(linked["id"] == RUN and linked["head_sha"] == EXECUTION
                and linked["head_branch"] == "main", "Wrong producer artifact linkage")
        require(artifact["expired"] is False and type(artifact["id"]) is int and artifact["id"] > 0
                and type(artifact["size_in_bytes"]) is int and artifact["size_in_bytes"] > 0
                and re.fullmatch(r"sha256:[0-9a-f]{64}", artifact.get("digest") or ""),
                "Invalid producer artifact metadata")
        inventory.append({key: artifact[key] for key in
                          ("id", "name", "size_in_bytes", "digest", "expired", "expires_at")})
    return {"producer": expected, "productSha": PRODUCT,
            "jobs": {name: by_name[name]["databaseId"] for name in EXPECTED},
            "artifacts": inventory}


def gh(*args):
    return json.loads(subprocess.check_output(["gh", *args], text=True, timeout=35))


if __name__ == "__main__":
    run = gh("api", f"repos/{REPO}/actions/runs/{RUN}")
    jobs = gh("run", "view", str(RUN), "-R", REPO, "--json", "jobs")["jobs"]
    artifacts = gh("api", f"repos/{REPO}/actions/runs/{RUN}/artifacts?per_page=100")
    require(artifacts["total_count"] == len(artifacts["artifacts"]), "Incomplete artifact listing")
    print(json.dumps(project(run, jobs, artifacts["artifacts"]), indent=2, sort_keys=True))
