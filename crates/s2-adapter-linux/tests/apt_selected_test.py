"""Offline native proof checks. No APT bindings or package manager required."""
import importlib.util
from pathlib import Path
from types import SimpleNamespace as Obj
from unittest import TestCase, main
from unittest.mock import Mock, patch

spec = importlib.util.spec_from_file_location(
    "pinned", Path(__file__).parents[1] / "src/packages/apt_selected.py")
pinned = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pinned)


class PinnedAPT(TestCase):
    def setUp(self):
        origin = Obj(origin="Debian", label="Debian-Security", site="repo",
                     archive="stable-security", component="main", trusted=True)
        self.pkg = Obj(fullname="test:i386", installed=Obj(version="1"),
                       candidate=Obj(version="2", architecture="i386", origins=[origin],
                                     record={"SHA256": "abc"}),
                       _pkg=Obj(selected_state=0), marked_upgrade=True, marked_delete=False)
        self.packages = {("test", "i386"): self.pkg}
        self.targets = [pinned.target(self.pkg)]
        self.cache = Obj(broken_count=0, get_changes=lambda: self.marked, commit=Mock(return_value=True))
        self.pkg.mark_install = lambda **_: self.marked.append(self.pkg)
        self.result = Obj(stdout="Inst test:i386 [1] (2 Debian [i386])\nConf test:i386 (2 Debian [i386])\n")
        self.run = self.enterContext(patch.object(pinned.subprocess, "run", return_value=self.result))
        self.after = {"test:i386": Obj(installed=Obj(version="2"))}

    def invoke(self, expected=None):
        self.marked = []
        req = {"targets": self.targets} if expected is None else {"execute": expected}
        return pinned.execute(self.cache, self.packages, req, 7, lambda: self.after)

    def test_plan_and_readback(self):
        plan = self.invoke()
        self.assertEqual(plan["targets"][0]["origin"], "security")
        self.assertEqual(plan["dependencies"], [])
        self.assertIn("reboot_required", plan)
        self.assertEqual(self.run.call_args.args[0], [
            "/usr/bin/apt-get", "-s", "--no-remove", "install", "--", "test:i386=2"])
        self.cache.commit.assert_not_called()
        self.assertEqual(self.invoke(plan)["versions"], ["2"])
        self.cache.commit.assert_called_once_with(allow_unauthenticated=False)

    def test_dependency_closure_is_disclosed_and_blocked(self):
        self.result.stdout += "Inst extra (5 Debian [amd64])\nConf extra (5 Debian [amd64])\n"
        plan = self.invoke()
        self.assertEqual(plan["dependencies"], ["extra:amd64=5"])
        with self.assertRaises(RuntimeError):
            self.invoke(plan)
        self.cache.commit.assert_not_called()

    def test_untrusted_and_held(self):
        self.pkg._pkg.selected_state = 7
        self.assertIn("held", str(self.invoke()["blocked"]))
        self.pkg.candidate.origins[0].trusted = False
        self.targets = [pinned.target(self.pkg)]
        plan = self.invoke()
        self.assertEqual(len(plan["blocked"]), 2)
        with self.assertRaises(RuntimeError):
            self.invoke(plan)
        self.cache.commit.assert_not_called()

    def test_candidate_and_repository_drift(self):
        plan = self.invoke()
        self.pkg.candidate.origins[0].site = "different"
        with self.assertRaises(RuntimeError):
            self.invoke(plan)
        self.pkg.candidate.version = "3"
        with self.assertRaises(RuntimeError):
            self.invoke(plan)
        self.cache.commit.assert_not_called()

    def test_unselected_configuration(self):
        self.result.stdout += "Conf stale (1 Debian [i386])\n"
        with self.assertRaises(RuntimeError):
            self.invoke()
        self.cache.commit.assert_not_called()

    def test_incomplete_simulation(self):
        self.result.stdout = "Inst test [1] (2"
        with self.assertRaises(RuntimeError):
            self.invoke()
        self.cache.commit.assert_not_called()


if __name__ == "__main__":
    main()
