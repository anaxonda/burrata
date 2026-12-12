"""Exercise the actual Git attributes and index stages in an isolated repository."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
REGEN = ROOT / "scripts/dev/regen-tool-golden"
COMMANDS = Path("crates/burrata-service/data/commands.json")
CATALOG = Path("crates/burrata-service/src/catalog.rs")
GOLDEN = Path("src-tauri/tests/fixtures/automation_tools.golden.json")
LOG = Path("docs/api-improvements.md")


class RegistryMerge(unittest.TestCase):
    def command(self, *args, ok=True):
        result = subprocess.run(args, cwd=self.root, text=True, capture_output=True)
        self.assertEqual(result.returncode == 0, ok, result.stderr + result.stdout)
        return result

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for path in (COMMANDS, CATALOG, GOLDEN, LOG, Path(".gitattributes")):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / path, self.root / path)
        self.command("git", "init", "-q", "-b", "left")
        self.command("git", "config", "user.name", "fixture")
        self.command("git", "config", "user.email", "fixture@example.org")
        self.command("git", "add", ".")
        self.command("git", "commit", "-qm", "base")
        self.command("git", "branch", "right")
        self.command(REGEN, "--check")

    def append(self, branch, names):
        self.command("git", "checkout", "-q", branch)
        path = self.root / COMMANDS
        text = path.read_text().rstrip()[:-1].rstrip()
        for name in names:
            tool = dict(json.loads(path.read_text())[0], name=name, scope="read")
            text += ",\n" + json.dumps(tool)
        path.write_text(text + "\n]\n")
        log = self.root / LOG
        log.write_text(log.read_text().replace("## Open\n", f"## Open\n- {branch}\n"))
        self.command(REGEN, "--check", ok=False)
        self.command(REGEN)
        self.command("git", "commit", "-qam", branch)

    def test_parallel_append(self):
        self.append("left", ["one"])
        self.append("right", ["two", "three"])
        self.command("git", "merge", "left", ok=False)
        log = (self.root / LOG).read_text()
        opened, done = log.split("## Done")
        for bullet in ("- left\n", "- right\n"):
            self.assertIn(bullet, opened)
            self.assertNotIn(bullet, done)
        self.command(REGEN, "--merge")
        self.command("git", "add", COMMANDS, GOLDEN, CATALOG)
        self.command(REGEN, "--check")
        self.assertEqual(self.command("git", "ls-files", "-u").stdout, "")
        tools = json.loads((self.root / GOLDEN).read_text())
        self.assertEqual([t["name"] for t in tools[-3:]], ["two", "three", "one"])
        self.assertIn(f"assert_eq!(registry.len(), {len(tools)});", (self.root / CATALOG).read_text())

    def test_duplicate_refused_before_writing(self):
        self.append("left", ["same"])
        self.append("right", ["other", "same"])
        self.command("git", "merge", "left", ok=False)
        before = (self.root / COMMANDS).read_bytes()
        self.assertIn("duplicate", self.command(REGEN, "--merge", ok=False).stderr)
        self.assertEqual(before, (self.root / COMMANDS).read_bytes())
