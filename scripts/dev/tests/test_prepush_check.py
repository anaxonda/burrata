import importlib.machinery
import importlib.util
import json
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch

PATH = Path(__file__).resolve().parents[1] / "prepush-check"
loader = importlib.machinery.SourceFileLoader("prepush_check", str(PATH))
spec = importlib.util.spec_from_loader("prepush_check", loader)
pc = importlib.util.module_from_spec(spec)
loader.exec_module(pc)


class CrateMapping(unittest.TestCase):
    def test_metadata_mapping_and_longest_prefix(self):
        metadata = {
            "workspace_members": ["a", "b", "c"],
            "packages": [
                {"id": "a", "name": "burrata-core", "manifest_path": "/r/crates/burrata-core/Cargo.toml"},
                {"id": "b", "name": "burrata", "manifest_path": "/r/src-tauri/Cargo.toml"},
                {"id": "c", "name": "nested", "manifest_path": "/r/crates/burrata-core/nested/Cargo.toml"},
                {"id": "x", "name": "external", "manifest_path": "/elsewhere/Cargo.toml"},
            ],
        }
        dirs = pc.packages_from_metadata(metadata, "/r")
        self.assertEqual(dirs["crates/burrata-core"], "burrata-core")
        self.assertNotIn("external", dirs.values())
        files = ["crates/burrata-core/src/lib.rs", "crates/burrata-core/nested/src/x.rs", "src-tauri/src/lib.rs", "docs/a.md", "crates/burrata-core-other/x.rs"]
        self.assertEqual(pc.changed_crates(files, dirs), ["burrata", "burrata-core", "nested"])

    def test_module_filters(self):
        self.assertEqual(pc.module_filter_for_path("src-tauri/src/foo.rs"), "foo::")
        self.assertEqual(pc.module_filter_for_path("src-tauri/src/foo/bar.rs"), "foo::bar::")
        self.assertEqual(pc.module_filter_for_path("src-tauri/src/foo/mod.rs"), "foo::")
        self.assertIsNone(pc.module_filter_for_path("src-tauri/src/lib.rs"))
        self.assertIsNone(pc.module_filter_for_path("crates/x/src/lib.rs"))

    def test_lib_filters_pick_enclosing_test_module(self):
        source = textwrap.dedent("""\
            fn helper() {}

            #[cfg(test)]
            mod budget_tests {
                #[test]
                fn a() {
                    assert_eq!(1, 1);
                }
            }
            """)
        self.assertEqual(pc.lib_filters_for_changed_lines(source, [7]), ["budget_tests::"])
        self.assertEqual(pc.lib_filters_for_changed_lines(source, [1]), ["budget_tests::"])


class StaleDefaults(unittest.TestCase):
    DIFF = textwrap.dedent("""\
        diff --git a/src-tauri/src/lib.rs b/src-tauri/src/lib.rs
        --- a/src-tauri/src/lib.rs
        +++ b/src-tauri/src/lib.rs
        @@ -10 +10 @@
        -const PLAYBACK_STARTUP_BUDGET_SECS: u64 = 20;
        +const PLAYBACK_STARTUP_BUDGET_SECS: u64 = 30;
        diff --git a/src-tauri/schemas/commands.json b/src-tauri/schemas/commands.json
        --- a/src-tauri/schemas/commands.json
        +++ b/src-tauri/schemas/commands.json
        @@ -3 +3 @@
        -  "required": ["release", "artist"]
        +  "required": ["release"]
        """)

    def test_extracts_changes(self):
        changes = pc.extract_default_changes(self.DIFF)
        self.assertIn(pc.DefaultChange("src-tauri/src/lib.rs", "PLAYBACK_STARTUP_BUDGET_SECS", "20", "30"), changes)
        self.assertIn(pc.DefaultChange("src-tauri/schemas/commands.json", "required", '["release","artist"]', '["release"]'), changes)

    def test_unchanged_value_is_not_reported(self):
        diff = self.DIFF.replace("= 30;", "= 20;")
        self.assertEqual([c for c in pc.extract_default_changes(diff) if c.ident == "PLAYBACK_STARTUP_BUDGET_SECS"], [])

    def test_finds_stale_numeric_and_array(self):
        changes = pc.extract_default_changes(self.DIFF)
        files = {
            "src-tauri/src/budget_tests.rs": "#[test]\nfn a() {\n    let playback_startup_budget_secs = 20;\n    assert_eq!(budget(), 20);\n}\n",
            "src-tauri/src/other_tests.rs": "#[test]\nfn b() {\n    assert_eq!(x, 20); // unrelated\n}\n",
            "src/schema.test.ts": 'expect(required).toEqual(["release", "artist"]);\n',
        }
        report = pc.find_stale_candidates(changes, files)
        self.assertTrue(any("budget_tests.rs:3" in r for r in report), report)
        self.assertFalse(any("other_tests.rs" in r for r in report), report)
        self.assertTrue(any("schema.test.ts:1" in r for r in report), report)

    def test_non_test_code_in_changed_file_is_ignored(self):
        changes = [pc.DefaultChange("a.rs", "LIMIT", "20", "30")]
        files = {"a.rs": "const LIMIT: u64 = 30;\nfn f() { LIMIT_OLD = 20; let limit = 20; }\n#[cfg(test)]\nmod tests {\n}\n"}
        self.assertEqual(pc.find_stale_candidates(changes, files), [])

    def test_only_changed_test_lines_and_new_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stale = 'expect(version).toBe("old");'
            (root / "a.test.ts").write_text(f"{stale}\n{stale}\n")
            (root / "b.test.ts").write_text(stale)
            diff = """+++ b/config.json
@@ -1 +1 @@
-"version": "old"
+"version": "new"
+++ b/a.test.ts
@@ -1,0 +2 @@
+expect(version).toBe("old");
"""
            hits = pc.stale_default_scan(root, diff, {"b.test.ts"})
            self.assertEqual(sorted(h.split(": still")[0] for h in hits), ["a.test.ts:2", "b.test.ts:1"])


class Modes(unittest.TestCase):
    def commands(self, mode, paths):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts/x").mkdir(parents=True)
            (root / "scripts/x/Cargo.toml").touch()
            metadata = {"workspace_members": ["a", "b"], "packages": [
                {"id": "a", "name": "burrata", "manifest_path": str(root / "src-tauri/Cargo.toml")},
                {"id": "b", "name": "core", "manifest_path": str(root / "crates/core/Cargo.toml")},
            ]}

            def output(args, cwd, check=True):
                if args[:3] == ["scripts/dev/heavy", "cargo", "metadata"]:
                    return json.dumps(metadata)
                if args[-1] == "*Cargo.toml":
                    return "scripts/x/Cargo.toml"
                return ""

            with (patch.object(pc, "repo_root", return_value=root),
                  patch.object(pc, "changed_files", return_value=paths) as changed,
                  patch.object(pc, "run_text", side_effect=output),
                  patch.object(pc, "find_heavy", return_value=["heavy"]),
                  patch.object(pc, "run_command") as run):
                self.assertEqual(pc.main([mode, "--base", "before"]), 0)
                changed.assert_called_once_with(root, "before")
                return [call.args[2] for call in run.call_args_list]

    def test_quick_desktop_even_for_deleted_non_rust_file(self):
        check = ["heavy", "python3", "scripts/burrata-dev", "check"]
        self.assertIn(check, self.commands("--quick", ["src-tauri/config.json"]))
        self.assertNotIn(check, self.commands("--quick", ["src/view.ts"]))

    def test_integration_without_frontend_changes(self):
        cmds = self.commands("--integration", ["src-tauri/src/lib.rs", "crates/core/src/lib.rs", "scripts/x/a.rs"])
        self.assertIn(["heavy", "npx", "vitest", "run"], cmds)
        self.assertIn(["heavy", "python3", "scripts/burrata-dev", "check"], cmds)
        for package in ("burrata", "core"):
            self.assertIn(["heavy", "cargo", "test", "--locked", "--no-fail-fast", "-p", package], cmds)
        self.assertIn(["heavy", "cargo", "test", "--manifest-path", "scripts/x/Cargo.toml"], cmds)
        self.assertFalse(any("--lib" in cmd or "related" in cmd for cmd in cmds))

    def test_integration_always_checks_desktop(self):
        cmds = self.commands("--integration", ["README.md"])
        self.assertIn(["heavy", "python3", "scripts/burrata-dev", "check"], cmds)
        self.assertIn(["heavy", "npx", "vitest", "run"], cmds)


class PlatformScan(unittest.TestCase):
    def findings(self, source, lines=None, path="src-tauri/src/x_tests.rs"):
        numbers = lines or list(range(1, len(source.split("\n")) + 1))
        return pc.platform_findings(path, textwrap.dedent(source), numbers)

    def test_flags_unix_api(self):
        found = self.findings("""\
            #[test]
            fn t() {
                use std::os::unix::fs::PermissionsExt;
                std::os::unix::fs::symlink(a, b).unwrap();
                let p = "/tmp/x";
            }
            """)
        joined = "\n".join(found)
        self.assertIn("Unix-only API", joined)
        self.assertIn("symlink", joined)
        self.assertIn("/tmp", joined)

    def test_cfg_all_test_unix_gate_suppresses(self):
        self.assertEqual(self.findings("""\
            #[cfg(all(test, unix))]
            mod macos_stage_cleanup_tests {
                #[test]
                fn t() {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::Permissions::from_mode(0o700);
                }
            }
            """), [])
        self.assertNotEqual(self.findings("""\
            #[cfg(all(test, not(windows)))]
            #[test]
            fn t() {
                let _ = std::fs::Permissions::from_mode(0o700);
            }
            """), [])

    def test_linux_test_gate_and_braced_import_suppress(self):
        for gate in ('#[cfg(all(test, target_os = "linux"))]', '#[cfg(target_os = "linux")]'):
            self.assertEqual(self.findings(gate + """
#[test]
fn t() {
    use std::{fs, os::unix::fs::symlink};
    let _ = std::fs::Permissions::from_mode(0o700);
}
"""), [])
        for gate in ('#[cfg(all(test, target_os = "windows"))]', "#[cfg(test)]"):
            self.assertEqual(len(self.findings(gate + """
#[test]
fn t() {
    use std::{fs, os::unix::fs::symlink};
}
""")), 1)
        # A gate on a neighbouring function must not cover this one.
        self.assertEqual(len(self.findings("""\
            #[cfg(target_os = "linux")]
            #[test]
            fn gated() {
            }
            #[test]
            fn open() {
                use std::{fs, os::unix::fs::symlink};
            }
            """)), 1)

    def test_cfg_unix_gate_suppresses(self):
        self.assertEqual(self.findings("""\
            #[cfg(unix)]
            #[test]
            fn t() {
                std::os::unix::fs::symlink(a, b).unwrap();
            }
            """), [])
        self.assertEqual(self.findings("""\
            #[cfg(unix)]
            mod unix_tests {
                #[test]
                fn t() {
                    let _ = "/tmp/x";
                }
            }
            """), [])
        self.assertEqual(self.findings("""\
            #[test]
            fn t() {
                #[cfg(unix)]
                use std::os::unix::fs::PermissionsExt;
            }
            """), [])

    def test_set_modified_on_file_open(self):
        found = self.findings("""\
            #[test]
            fn t() {
                let handle = File::open(&dir).unwrap();
                handle.set_modified(time).unwrap();
            }
            """)
        self.assertTrue(any("set_modified" in f for f in found), found)

    def test_set_modified_with_open_options_ok(self):
        self.assertEqual(self.findings("""\
            #[test]
            fn t() {
                let handle = OpenOptions::new().write(true).open(&file).unwrap();
                handle.set_modified(time).unwrap();
            }
            """), [])

    def test_path_separator(self):
        found = self.findings('#[test]\nfn t() { let parts: Vec<_> = path_var.split(\':\').collect(); }\n')
        self.assertTrue(any("path-list separator" in f for f in found), found)

    def test_only_changed_test_lines_in_non_test_file(self):
        source = 'fn prod() { let _ = "/tmp/x"; }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() {\n        let _ = "/tmp/y";\n    }\n}\n'
        self.assertEqual(self.findings(source, path="src-tauri/src/foo.rs", lines=[1]), [])
        self.assertEqual(len(self.findings(source, path="src-tauri/src/foo.rs", lines=[6])), 1)


WORKFLOW = textwrap.dedent("""\
    name: CI
    jobs:
      test:
        runs-on: ${{ matrix.os }}
        steps:
          - run: sudo apt-get install -y build-essential libdbus-1-dev libgtk-3-dev
          - run: cargo test --workspace --locked
      daemon:
        runs-on: ubuntu-22.04
        steps:
          - run: sudo apt-get install -y build-essential
          - run: cargo build --locked -p burrata-daemon --bins
      cli:
        runs-on: ubuntu-22.04
        steps:
          - run: cargo test --locked -p burrata-cli
      desktop:
        runs-on: ubuntu-22.04
        steps:
          - run: sudo apt-get install -y build-essential libdbus-1-dev
          - run: cargo check --locked --manifest-path src-tauri/Cargo.toml --lib
      mac:
        runs-on: macos-14
        steps:
          - run: cargo test -p burrata-daemon
    """)


class CiConsistency(unittest.TestCase):
    def test_findings(self):
        found = pc.ci_consistency({"ci.yml": WORKFLOW}, ["burrata", "burrata-daemon"], ["burrata", "burrata-daemon", "burrata-cli"])
        text = "\n".join(found)
        self.assertIn("job `daemon`", text)
        self.assertIn("libdbus-1-dev", text)
        self.assertNotIn("job `cli`", text)  # burrata-cli does not reach libdbus-sys
        self.assertNotIn("job `mac`", text)  # not a Linux job
        self.assertIn("job `desktop`", text)  # misses libgtk-3-dev from the main job
        self.assertIn("libgtk-3-dev", text)
        self.assertNotIn("ci.yml: job `test`", text)

    def test_split_jobs_and_apt(self):
        jobs = pc.split_jobs(WORKFLOW)
        self.assertEqual(list(jobs), ["test", "daemon", "cli", "desktop", "mac"])
        self.assertEqual(pc.apt_packages(jobs["desktop"]), {"build-essential", "libdbus-1-dev"})

    def test_real_workflows_parse(self):
        root = Path(__file__).resolve().parents[3]
        text = (root / ".github/workflows/ci.yml").read_text()
        self.assertIn("test", pc.split_jobs(text))


class DefaultBase(unittest.TestCase):
    def setUp(self):
        import subprocess, tempfile
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.git = lambda *a: subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *a], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()
        self.git("init", "-q", "-b", "main")
        self.commit("a")

    def tearDown(self):
        self.tmp.cleanup()

    def commit(self, name):
        (self.root / name).write_text(name)
        self.git("add", name)
        self.git("commit", "-q", "-m", name)
        return self.git("rev-parse", "HEAD")

    def test_integration_branch_beats_main_without_upstream(self):
        main = self.git("rev-parse", "HEAD")
        self.git("checkout", "-q", "-b", "claude-step-s")
        step = self.commit("b")
        self.git("checkout", "-q", "-b", "agent")
        self.commit("c")
        calls = []
        self.assertEqual(pc.default_base(self.root, fetch=calls.append), step)
        self.assertNotEqual(step, main)
        self.assertEqual(calls, [])

    def test_unrelated_integration_branch_is_skipped(self):
        main = self.git("rev-parse", "HEAD")
        self.git("checkout", "-q", "-b", "claude-step-s")
        self.commit("b")
        self.git("checkout", "-q", "main")
        self.git("checkout", "-q", "-b", "agent")
        self.commit("c")
        calls = []
        self.assertEqual(pc.default_base(self.root, fetch=calls.append), main)
        self.assertEqual(len(calls), 1)  # fell through to main after trying to fetch

    def test_origin_main_after_fetch_when_no_integration_branch(self):
        main = self.git("rev-parse", "HEAD")
        self.git("update-ref", "refs/remotes/origin/main", main)
        self.git("checkout", "-q", "-b", "agent")
        self.commit("c")
        self.assertEqual(pc.default_base(self.root, fetch=lambda r: None), main)

    def test_upstream_merge_base_wins(self):
        self.git("checkout", "-q", "-b", "agent")
        up = self.commit("b")
        self.git("update-ref", "refs/remotes/origin/agent", up)
        self.git("config", "remote.origin.url", ".")
        self.git("config", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*")
        self.git("config", "branch.agent.remote", "origin")
        self.git("config", "branch.agent.merge", "refs/heads/agent")
        self.commit("c")
        self.assertEqual(pc.default_base(self.root, fetch=lambda r: self.fail("no fetch")), up)

    def test_untracked_noise_is_ignored(self):
        base = self.git("rev-parse", "HEAD")
        for name in ("src-tauri/permissions/autogenerated/x.toml", "src-tauri/resources/y.bin", "real.txt"):
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("x")
        self.assertEqual(pc.changed_files(self.root, base), ["real.txt"])


class StaleSameLine(unittest.TestCase):
    def test_value_changed_in_a_test_file_stays_local_to_it(self):
        changes = [pc.DefaultChange("crates/x/tests/fixtures/a.json", "provider", '"musicbrainz"', '"discogs"')]
        files = {
            "src/other.test.ts": 'const row = { provider: "musicbrainz" };\n',
            "crates/x/tests/fixtures/a.json": 'provider: "musicbrainz"\n',
        }
        report = pc.find_stale_candidates(changes, files)
        self.assertTrue(all("other.test.ts" not in r for r in report), report)

    def test_value_changed_in_source_still_reaches_other_tests(self):
        changes = [pc.DefaultChange("src/lib/defaults.ts", "provider", '"musicbrainz"', '"discogs"')]
        files = {"src/other.test.ts": 'const row = { provider: "musicbrainz" };\n'}
        self.assertEqual(len(pc.find_stale_candidates(changes, files)), 1)


    def test_sql_equals_one_is_not_a_match(self):
        changes = [pc.DefaultChange("src/a.rs", "AVAILABILITY_MASK_REVISION", "1", "2")]
        files = {"src/b_tests.rs": "#[test]\nfn t() {\n    // availability mask revision\n    conn.execute(\"UPDATE t SET x=1\");\n}\n"}
        self.assertEqual(pc.find_stale_candidates(changes, files), [])

    def test_ident_on_same_line_matches(self):
        changes = [pc.DefaultChange("src/a.rs", "AVAILABILITY_MASK_REVISION", "1", "2")]
        files = {"src/b_tests.rs": "#[test]\nfn t() {\n    assert_eq!(availability_mask_revision(), 1);\n}\n"}
        self.assertEqual(len(pc.find_stale_candidates(changes, files)), 1)

    def test_ident_on_neighbouring_line_does_not_match(self):
        changes = [pc.DefaultChange("src/a.rs", "LIMIT", "20", "30")]
        files = {"src/b_tests.rs": "#[test]\nfn t() {\n    let limit = compute(\n        20,\n    );\n}\n"}
        self.assertEqual(pc.find_stale_candidates(changes, files), [])


class AuditSecrets(unittest.TestCase):
    def test_audit_secrets_step_targets_an_existing_script_and_passes(self):
        import subprocess
        root = Path(__file__).resolve().parents[3]
        command = pc.audit_secrets_command()
        self.assertEqual(command[0], "python3")
        self.assertTrue((root / command[1]).is_file())
        self.assertEqual(subprocess.run(command, cwd=root, capture_output=True).returncode, 0)


class HangProtection(unittest.TestCase):
    def test_watch_flags_test_over_limit(self):
        w = pc.SlowTestWatch(300)
        w.feed("test a::b::slow has been running for over 60 seconds", 1000)
        self.assertIsNone(w.overdue(1100))
        self.assertEqual(w.overdue(1000 + 240), "a::b::slow")

    def test_watch_clears_finished_test(self):
        w = pc.SlowTestWatch(300)
        w.feed("test x has been running for over 60 seconds", 0)
        w.feed("test x ... ok", 100)
        self.assertIsNone(w.overdue(10000))

    def test_run_guarded_kills_hung_test(self):
        script = ("import time,sys\n"
                  "print('test hang::me has been running for over 60 seconds', flush=True)\n"
                  "time.sleep(60)\n")
        started = __import__("time").time()
        code, note = pc.run_guarded(["python3", "-c", script], ".", step_timeout=50, test_timeout=61, poll=0.2)
        self.assertEqual(code, 1)
        self.assertIn("hung test hang::me", note)
        self.assertLess(__import__("time").time() - started, 20)

    def test_run_guarded_step_timeout(self):
        code, note = pc.run_guarded(["python3", "-c", "import time; time.sleep(60)"], ".", step_timeout=1, poll=0.2)
        self.assertEqual((code, note), (1, "step timeout 1s"))

    def test_run_guarded_passes_exit_code(self):
        self.assertEqual(pc.run_guarded(["python3", "-c", "raise SystemExit(3)"], ".")[0], 3)


class SharedCrateRelated(unittest.TestCase):
    def make_root(self):
        import tempfile
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        (root / "crates/burrata-providers/src").mkdir(parents=True)
        (root / "crates/burrata-providers/src/slskd.rs").write_text("pub struct SlskdClientThing;\npub fn helper_one() {}\n")
        (root / "src-tauri/src").mkdir(parents=True)
        (root / "src-tauri/src/provider_split_tests.rs").write_text("use burrata_providers::slskd::*;\n#[test]\nfn t() {}\n")
        (root / "src-tauri/src/other_tests.rs").write_text("use burrata_providers::artists::X;\n")
        (root / "src-tauri/src/lib.rs").write_text(
            "#[cfg(test)]\nmod inline_tests {\n    use burrata_providers::SlskdClientThing;\n}\n\n#[cfg(test)]\nmod unrelated_tests {\n    fn a() {}\n}\n")
        return root

    def test_slskd_change_selects_provider_split_tests_and_symbol_users(self):
        root = self.make_root()
        dirs = {"crates/burrata-providers": "burrata-providers", "src-tauri": "burrata"}
        got = pc.related_src_tauri_filters(root, ["crates/burrata-providers/src/slskd.rs"], dirs)
        self.assertEqual(got, ["inline_tests::", "provider_split_tests::"])

    def test_non_shared_or_test_files_select_nothing(self):
        root = self.make_root()
        dirs = {"crates/burrata-providers": "burrata-providers", "src-tauri": "burrata"}
        self.assertEqual(pc.related_src_tauri_filters(root, ["src-tauri/src/lib.rs", "docs/x.md"], dirs), [])

    def test_ci_script_checks_skip_slow_ones_unless_triggered(self):
        names = [n for n, _ in pc.ci_script_checks(["src/App.svelte"])]
        self.assertIn("ci: audit-secrets tests", names)
        self.assertNotIn("ci: feed assembly", names)
        names = [n for n, _ in pc.ci_script_checks(["scripts/release/foo.py"])]
        self.assertIn("ci: feed assembly", names)

    def test_report_json_classifies_failures(self):
        r = pc.Report()
        r.add("fmt", "ok", 1.0)
        r.add("test x: t", "FAIL", 301.0, "hung test t over 300s")
        r.add("audit", "FAIL", 1.0, "exit 1")
        data = r.to_json("abc", "def", 10, 5, 303.0, False)
        self.assertEqual([s["failure_kind"] for s in data["steps"]], [None, "hung-test", "exit"])
        self.assertFalse(data["passed"])
        self.assertEqual(data["disk_free_before_bytes"], 10)


class CiMirror(unittest.TestCase):
    def test_changed_playback_race_test_selects_playback_and_innertube_suites(self):
        names = [n for n, _ in pc.ci_script_checks(["scripts/performance/ui_playback_races.test.cjs"])]
        self.assertIn("ci: playback measurement tests", names)
        self.assertIn("ci: innertube core/token fixtures", names)
        self.assertIn("ci: innertube driver fixtures (python)", names)
        unrelated = [n for n, _ in pc.ci_script_checks(["docs/x.md"])]
        self.assertNotIn("ci: playback measurement tests", unrelated)

    def test_node_commands_match_ci_workflow(self):
        workflow = (Path(__file__).resolve().parents[3] / ".github/workflows/ci.yml").read_text()
        for name, args, _t, _s in pc.CI_SCRIPT_CHECKS:
            if args[0] == "node" and args[1] == "--test":
                self.assertIn(" ".join(args), workflow, name)


class SummaryFiles(unittest.TestCase):
    def test_two_summaries_at_one_sha_do_not_overwrite_each_other(self):
        import os
        import tempfile
        import time
        root = Path(__file__).resolve().parents[3]
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["BURRATA_DEVLOOP_DIR"] = tmp
            try:
                quick, full = pc.Report(), pc.Report()
                full.add("fmt", "FAIL", 2.0, "exit 1")
                quick.add("fmt", "ok", 1.0)
                pc.write_summary(root, "b" * 40, full, "", 100, time.time() - 5, False)
                pc.write_summary(root, "b" * 40, quick, "", 100, time.time() - 1, True)  # same sha, same pid
                files = sorted(Path(tmp).glob("prepush-*.json"))
                self.assertEqual(len(files), 2)
                self.assertEqual([json.loads(f.read_text())["passed"] for f in files].count(False), 1)
                self.assertEqual(list(Path(tmp).glob("*.tmp")), [])
            finally:
                del os.environ["BURRATA_DEVLOOP_DIR"]

class GeneratedAndHook(unittest.TestCase):
    def test_drift_reports_modified_and_untracked_files(self):
        out = " M src-tauri/permissions/autogenerated/a.toml\n?? src-tauri/permissions/autogenerated/b.toml\n"
        findings = pc.generated_drift(out)
        self.assertEqual(len(findings), 2)
        self.assertTrue(all("commit the regenerated file" in f for f in findings))
        self.assertEqual(pc.generated_drift(""), [])

    def test_hook_profile_runs_contracts_but_not_the_lib_suite(self):
        cmds = Modes().commands("--hook", ["src/lib/a.ts"])
        self.assertIn(["python3", "scripts/check_contracts.py"], cmds)
        self.assertIn(["python3", "scripts/dev/regen-tool-golden", "--check"], cmds)
        self.assertIn(["python3", "scripts/dev/one-path-summary.py", "--check"], cmds)
        self.assertFalse(any("--lib" in c for c in cmds))


class HookScope(unittest.TestCase):
    def test_docs_ui_and_rust(self):
        self.assertEqual(pc.hook_scope(["docs/a.md", "README.md"]), "docs")
        self.assertEqual(pc.hook_scope(["docs/a.md", "src/lib/x.svelte", "src/app.css"]), "ui")
        self.assertEqual(pc.hook_scope(["src/lib/x.ts", "crates/a/src/lib.rs"]), "rust")
        self.assertEqual(pc.hook_scope(["package.json"]), "rust")
        self.assertEqual(pc.hook_scope(["scripts/dev/heavy"]), "rust")


if __name__ == "__main__":
    unittest.main()
