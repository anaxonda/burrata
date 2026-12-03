import json
from pathlib import Path
import tempfile
from unittest.mock import patch
import unittest
from simulate import check_plan, identity, rows_from_status, main, namespace_command, IsolationError
from isolated_apt import verify
from snapshot import metadata_files, materialize


class TransactionTests(unittest.TestCase):
    plan = ("Inst a (1 Ubuntu:24.04/noble [amd64])\n"
            "Inst b (2 Ubuntu:24.04/noble [all])\n"
            "Conf a (1 Ubuntu:24.04/noble [amd64])\n"
            "Conf b (2 Ubuntu:24.04/noble [all])\n")
    expected = {"a": ("1", "amd64"), "b": ("2", "all")}

    def test_exact_transaction(self):
        check_plan(self.plan, self.expected)

    def test_reject_upgrade_removal_and_purge(self):
        for line in ("Inst a [0.9] (1 Ubuntu:24.04/noble [amd64])", "Remv z [3]", "Purg z [3]"):
            with self.assertRaisesRegex(ValueError, "action"):
                check_plan(self.plan + line + "\n", self.expected)

    def test_reject_wrong_version_architecture_or_missing_configuration(self):
        for plan in (self.plan.replace("(2 ", "(3 "), self.plan.replace("[all]", "[amd64]"),
                     self.plan[:self.plan.rfind("Conf")]):
            with self.assertRaisesRegex(ValueError, "delta"):
                check_plan(plan, self.expected)

    def test_snapshot_allowlist_and_mismatch(self):
        carrier = Path(__file__).resolve().parent
        closure = json.loads((carrier / "closure.json").read_bytes())
        files = list(metadata_files(closure))
        self.assertEqual((len(files), sum(row[2] for row in files)), (9, 22619562))
        commands = []
        def wrong_bytes(argv, **kwargs):
            commands.append(argv)
            Path(argv[-2]).write_bytes(b"invalid")
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "metadata bytes"):
                materialize(Path(directory), carrier / "metadata/ubuntu-archive-2018.gpg", closure, wrong_bytes)
        self.assertEqual(len(commands), 1)
        self.assertEqual(commands[0][0], "/usr/bin/curl")

    def test_unprivileged_network_boundary(self):
        status = ("Uid:\t1001 1001 1001 1001\nGid:\t1002 1002 1002 1002\n"
                  "Groups:\nNoNewPrivs:\t1\n" + "".join(key + ":\t0000000000000000\n"
                      for key in ("CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb")))
        args = [1001, 1002, "net:[1]", "net:[2]", status, {"lo"}, "header\n", ""]
        verify(*args)
        for index, bad in ((3, "net:[1]"), (4, status.replace("CapEff:\t0", "CapEff:\t1")),
                           (4, status.replace("Groups:", "Groups: 0")), (5, {"lo", "eth0"}),
                           (6, "header\nroute\n")):
            altered = args.copy()
            altered[index] = bad
            with self.assertRaises(ValueError):
                verify(*altered)
        command = namespace_command(Path("/tmp/private"), Path("/tmp/private/apt.conf"),
                                    1001, 1002, "net:[1]", ["update"])
        self.assertEqual(command[:7], ["/usr/bin/sudo", "-n", "--", "/usr/bin/unshare",
                                      "--net", "--", "/usr/bin/setpriv"])
        self.assertIn("--bounding-set=-all", command)
        self.assertIn("--clear-groups", command)

    def test_isolation_failure_receipt_has_no_exception_text(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "receipt"
            with patch("simulate.identity", return_value={"attempt": 1}), patch(
                    "simulate.execute", side_effect=IsolationError("private detail")):
                self.assertEqual(main(output, {}), 1)
            self.assertEqual(json.loads(output.read_bytes())["phase"], "apt-isolation")
            self.assertNotIn(b"private detail", output.read_bytes())

    def test_attempt_and_workflow_mismatch_refuse(self):
        ref = "refs/heads/codex-schema16-noble-apt-slim-held"
        env = {"GITHUB_ACTIONS": "true", "GITHUB_REPOSITORY": "anaxonda/burrata",
               "GITHUB_REPOSITORY_ID": "1418340341", "GITHUB_EVENT_NAME": "workflow_dispatch",
               "GITHUB_REF": ref, "GITHUB_WORKFLOW_REF": "anaxonda/burrata/.github/workflows/smoke-installed.yml@" + ref,
               "GITHUB_JOB": "schema16-noble-apt-simulation", "GITHUB_RUN_ATTEMPT": "1",
               "GITHUB_SHA": "a" * 40, "GITHUB_WORKFLOW_SHA": "a" * 40, "GITHUB_RUN_ID": "7",
               "RUNNER_ENVIRONMENT": "github-hosted", "RUNNER_OS": "Linux"}
        self.assertEqual(identity(env)["run"], 7)
        for mismatch in ({"GITHUB_RUN_ATTEMPT": "2"}, {"GITHUB_WORKFLOW_SHA": "b" * 40},
                         {"GITHUB_REF": "refs/heads/main"}):
            with self.assertRaisesRegex(ValueError, "simulation-host-identity"):
                identity(env | mismatch)

    def test_parse_status_with_dependency_and_hold(self):
        raw = (b"Package: p\nStatus: hold ok installed\nArchitecture: amd64\n"
               b"Version: 1\nConflicts: a (>= 1)\n\n"
               b"Package: q\nStatus: deinstall ok config-files\nArchitecture: all\nVersion: 2\n")
        self.assertEqual(rows_from_status(raw), {("p", "amd64"): ["p", "1", "amd64", "hi "],
                                                ("q", "all"): ["q", "2", "all", "rc "]})


if __name__ == "__main__":
    unittest.main()
