"""S2 security transaction for Debian and Ubuntu-family APT caches."""
import apt
import apt_pkg
import hashlib
import json
import sys
from contextlib import nullcontext


def security(origin):
    return (origin.archive.endswith("-security") and
            (origin.origin, origin.label) in
            (("Debian", "Debian-Security"), ("Ubuntu", "Ubuntu")))


def select(cache):
    if cache.broken_count or cache.get_changes():
        raise RuntimeError("APT has unresolved changes")
    sources = apt_pkg.SourceList()
    sources.read_main_list()
    if not any(security(f) and (index := sources.find_index(f)) and index.is_trusted
               for f in cache._cache.file_list):
        raise RuntimeError("No trusted security index in the local APT cache")

    selected = {}
    for package in cache:
        if not package.is_installed or not package.is_upgradable:
            continue
        if package._pkg.selected_state == apt_pkg.SELSTATE_HOLD:
            continue
        candidate = package.candidate
        if not any(o.trusted and security(o) for o in candidate.origins):
            continue
        selected[package.fullname] = candidate.version
        package.mark_install(auto_fix=False, auto_inst=False, from_user=False)

    changes = cache.get_changes()
    if (cache.broken_count or len(changes) != len(selected) or
            any(not p.marked_upgrade or p.marked_delete or
                selected.get(p.fullname) != p.candidate.version for p in changes)):
        raise RuntimeError("Security selection requires an unverified dependency change")
    return selected


def main(mode):
    preview = mode == "preview"
    apt_pkg.init()
    with (nullcontext() if preview else apt_pkg.SystemLock()):
        cache = apt.Cache(memonly=True)
        selected = select(cache)
        token = hashlib.sha256(json.dumps(selected, sort_keys=True).encode()).hexdigest()
        if preview:
            print(len(selected), token)
        elif mode != token:
            raise RuntimeError("APT security selection changed since planning")
        elif selected and not cache.commit(allow_unauthenticated=False):
            raise RuntimeError("APT security update did not complete")


if __name__ == "__main__":
    main(sys.argv[1])
