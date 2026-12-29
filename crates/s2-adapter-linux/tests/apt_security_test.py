"""Offline regression checks for the embedded APT selector. No package manager required."""
import io
import runpy
import sys
import unittest
from contextlib import nullcontext, redirect_stdout
from pathlib import Path
from types import SimpleNamespace as Obj
from unittest.mock import patch


def origin(archive="stable-security", trusted=True):
    return Obj(archive=archive, origin="Debian", label="Debian-Security", trusted=trusted)


def package(name, source, held=False):
    item = Obj(fullname=name, is_installed=True, is_upgradable=True,
               candidate=Obj(origins=[source], version="2"),
               marked_upgrade=False, marked_delete=False, _pkg=Obj(selected_state=int(held)))

    def mark_install(**kwargs):
        if any(kwargs.values()):
            raise AssertionError("Unexpected dependency resolution")
        item.marked_upgrade = True

    item.mark_install = mark_install
    return item


class Cache(list):
    broken_count = 0
    commits = 0
    extra = False

    def get_changes(self):
        rows = [p for p in self if p.marked_upgrade]
        return rows + [package("other", origin("stable"))] if self.extra and rows else rows

    def commit(self, allow_unauthenticated):
        assert not allow_unauthenticated
        self.commits += 1
        return True


class SecuritySelection(unittest.TestCase):
    def setUp(self):
        self.cache = Cache([package("eligible", origin()), package("held", origin(), True),
                            package("untrusted", origin(trusted=False)),
                            package("regular", origin("stable"))])
        self.cache._cache = Obj(file_list=[origin()])
        index = Obj(read_main_list=lambda: None, find_index=lambda f: Obj(is_trusted=f.trusted))
        modules = dict(apt=Obj(Cache=lambda **kwargs: self.cache),
                       apt_pkg=Obj(SourceList=lambda: index, SELSTATE_HOLD=1,
                                   SystemLock=nullcontext, init=lambda: None))
        path = Path(__file__).parents[1] / "src/packages/apt_security.py"
        with patch.dict(sys.modules, modules):
            self.selector = runpy.run_path(str(path))

    def test_trust_hold_and_scope(self):
        self.assertEqual(self.selector["select"](self.cache), {"eligible": "2"})

    def test_untrusted_index(self):
        self.cache._cache.file_list[0].trusted = False
        with self.assertRaises(RuntimeError):
            self.selector["select"](self.cache)

    def test_extra_dependency(self):
        self.cache.extra = True
        with self.assertRaises(RuntimeError):
            self.selector["select"](self.cache)

    def test_version_change_prevents_commit(self):
        out = io.StringIO()
        with redirect_stdout(out):
            self.selector["main"]("preview")
        self.assertEqual(self.cache.commits, 0)
        self.cache[0].marked_upgrade = False
        self.cache[0].candidate.version = "3"
        with self.assertRaises(RuntimeError):
            self.selector["main"](out.getvalue().split()[1])
        self.assertEqual(self.cache.commits, 0)


if __name__ == "__main__":
    unittest.main()
