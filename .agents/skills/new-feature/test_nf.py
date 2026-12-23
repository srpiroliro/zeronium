"""End-to-end tests for nf in throwaway repos: python3 .agents/skills/new-feature/test_nf.py"""
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

NF = str(Path(__file__).with_name("nf"))
LINES = "".join(f"line {i}\n" for i in range(1, 21))


class NfTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.repo = self.root / "repo"
        self.env = {**os.environ, "ZERONIUM_ORIGIN": "chat:test", "GIT_AUTHOR_NAME": "t",
                    "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@t"}
        self.repo.mkdir()
        self.git("init", "-q", "-b", "main")
        (self.root / "ignore").write_text(".agents\n")
        self.git("config", "core.excludesFile", str(self.root / "ignore"))  # like the global gitignore here
        self.write("a.txt", LINES)
        self.write("s.txt", "s\n")
        self.git("add", ".")
        self.git("commit", "-qm", "chore: init")
        self.git("branch", "feat/x")
        self.git("switch", "-q", "feat/x")
        # Someone else's work, already here: a.txt line 1, staged s.txt, untracked o.txt.
        self.write("a.txt", LINES.replace("line 1\n", "line 1 THEIRS\n"))
        self.write("s.txt", "s staged\n")
        self.git("add", "s.txt")
        self.write("o.txt", "other\n")

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True,
                              capture_output=True, text=True).stdout

    def write(self, rel, text):
        p = self.repo / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def nf(self, *args):
        return subprocess.run([NF, *args], cwd=self.repo, env=self.env, capture_output=True, text=True)

    def ok(self, *args):
        r = self.nf(*args)
        self.assertEqual(r.returncode, 0, r.stderr)
        return r.stdout

    def files(self, rev="HEAD"):
        return self.git("show", "--name-only", "--format=", rev).split()

    def test_status(self):
        out = self.ok()
        self.assertIn("feat/x · base main, 0 ahead", out)
        self.assertIn("already uncommitted here: a.txt, o.txt, s.txt", out)

    def test_commit_takes_only_your_lines(self):
        self.ok()
        self.write("a.txt", (self.repo / "a.txt").read_text().replace("line 15\n", "line 15 MINE\n"))
        self.write("new.txt", "new\n")
        out = self.ok("commit", "-m", "feat: add new", "a.txt", "new.txt")
        self.assertIn("left uncommitted, as before: the other changes in a.txt", out)
        self.assertIn("main..feat/x:", out)
        self.assertEqual(self.files(), ["a.txt", "new.txt"])
        committed = self.git("show", "HEAD:a.txt")
        self.assertIn("line 15 MINE", committed)
        self.assertNotIn("THEIRS", committed)
        # Others' changes are exactly where they were: unstaged line, staged file, untracked file.
        self.assertIn("THEIRS", (self.repo / "a.txt").read_text())
        status = self.git("status", "--porcelain")
        self.assertIn(" M a.txt", status)
        self.assertIn("M  s.txt", status)
        self.assertIn("?? o.txt", status)
        self.assertNotIn("new.txt", status)
        # A second edit of the same file still leaves their line out.
        self.write("a.txt", (self.repo / "a.txt").read_text().replace("line 16\n", "line 16 MINE\n"))
        self.ok("commit", "-m", "feat: touch line sixteen", "a.txt")
        self.assertNotIn("THEIRS", self.git("show", "HEAD:a.txt"))

    def test_overlap_refuses_then_whole(self):
        self.ok()
        self.write("a.txt", (self.repo / "a.txt").read_text().replace("line 1 THEIRS\n", "line 1 MINE\n"))
        r = self.nf("commit", "-m", "fix: touch line one", "a.txt")
        self.assertEqual(r.returncode, 3)
        self.assertIn("overlap", r.stderr)
        self.assertEqual(self.git("rev-list", "--count", "HEAD"), "1\n")
        self.ok("commit", "-m", "fix: touch line one", "--whole", "a.txt")
        self.assertIn("line 1 MINE", self.git("show", "HEAD:a.txt"))

    def test_files_already_dirty_need_whole(self):
        self.ok()
        r = self.nf("commit", "-m", "feat: take s", "s.txt")  # untouched since nf: someone else's
        self.assertEqual(r.returncode, 3)
        self.assertIn("unchanged since `nf`", r.stderr)
        self.write("o.txt", "other\nmine\n")
        r = self.nf("commit", "-m", "feat: extend o", "o.txt")
        self.assertEqual(r.returncode, 3)
        self.assertIn("already untracked", r.stderr)
        self.ok("commit", "-m", "feat: extend o", "--whole", "o.txt")
        self.assertEqual(self.git("show", "HEAD:o.txt"), "other\nmine\n")

    def test_paths_required(self):
        self.ok()
        self.write("new.txt", "new\n")
        r = self.nf("commit", "-m", "feat: add new")
        self.assertEqual(r.returncode, 2)
        self.assertIn("changed since `nf`: new.txt", r.stderr)

    def test_without_nf_commits_whole_files(self):
        self.write("new.txt", "new\n")
        out = self.ok("commit", "-m", "feat: add new", "new.txt", "a.txt")
        self.assertIn("no `nf` run this turn", out)
        self.assertIn("THEIRS", self.git("show", "HEAD:a.txt"))

    def test_ignored_agent_dir_and_secrets(self):
        self.ok()
        self.write(".agents/skills/x/SKILL.md", "skill\n")
        self.assertEqual(self.git("status", "--porcelain", "--", ".agents"), "")  # hidden from git status
        self.ok("commit", "-m", "feat: add skill", ".agents/skills/x/SKILL.md")
        self.assertEqual(self.files(), [".agents/skills/x/SKILL.md"])
        self.write(".env.local", "TOKEN=x\n")
        self.assertEqual(self.nf("commit", "-m", "chore: env", ".env.local").returncode, 2)

    def test_bad_messages_rejected(self):
        self.write("new.txt", "new\n")
        for msg in ("feat(zgx): scoped", "added stuff", "feat: trailing.", "feat: x\n\nbody",
                    "feat: x\n\nCo-Authored-By: Bot <b@b>", "merge: whatever"):
            self.assertEqual(self.nf("commit", "-m", msg, "new.txt").returncode, 2, msg)

    def test_on_main_and_auto_named(self):
        self.git("switch", "-q", "main")
        self.assertIn("main · commits land here, no merge step", self.ok())
        self.git("switch", "-q", "-c", "zeronium/some-long-auto-branch-name-here")
        self.assertIn("git branch -m <type>/some-long-auto-branch-name", self.ok())

    def test_release_check_only_for_shipped_code(self):
        self.ok()
        self.write("docs/notes.md", "doc\n")
        out = self.ok("commit", "-m", "docs: add notes", "docs/notes.md")
        self.assertNotIn("zrelease", out)
        self.write("apps/zgx/ui/screen.luau", "return {}\n")
        out = self.ok("commit", "-m", "feat: add screen", "apps/zgx/ui/screen.luau")
        self.assertIn("scripts/dev/zrelease <x.y.z> --push after merge", out)


if __name__ == "__main__":
    unittest.main()
