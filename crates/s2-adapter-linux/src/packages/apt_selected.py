"""Read the local cache and commit only an exact, independently simulated set."""
import json
import os
import re
import subprocess
import sys
from contextlib import nullcontext


def identity(package):
    return package.fullname.split(":")[0], package.candidate.architecture


def target(package):
    name, arch = identity(package)
    candidate = package.candidate
    security = any(o.trusted and o.archive.endswith("-security") and
                   (o.origin, o.label) in (("Debian", "Debian-Security"), ("Ubuntu", "Ubuntu"))
                   for o in candidate.origins)
    return dict(manager="apt", name=name, arch=arch, origin="security" if security else "system",
                installed_version=package.installed.version, candidate_version=candidate.version)


def inventory(packages):
    for p in packages:
        t = target(p)
        yield dict(id="apt:" + p.fullname, manager="apt", name=t["name"], arch=t["arch"],
                   version=t["installed_version"], available_version=t["candidate_version"],
                   update_available=True, origin=t["origin"], security=t["origin"] == "security",
                   summary=", ".join(sorted(set(o.archive for o in p.candidate.origins))))


def simulate(pins):
    result = subprocess.run(
        ["/usr/bin/apt-get", "-s", "--no-remove", "install", "--", *pins],
        env=dict(os.environ, LC_ALL="C"), timeout=45, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True)
    changes = {}
    configured = {}
    for line in result.stdout.splitlines():
        if line.startswith(("Remv ", "Purg ")):
            raise RuntimeError("APT simulation requires removals")
        if not line.startswith(("Inst ", "Conf ")):
            continue
        match = re.match(r"(?:Inst|Conf) (\S+)(?: \[[^]]+\])? \((\S+) .*?\[([\w-]+)\]\)", line)
        if not match:
            raise RuntimeError("Incomplete APT simulation evidence")
        name, version, arch = match.groups()
        key = (name.split(":")[0], arch)
        operations = changes if line.startswith("Inst ") else configured
        if key in operations:
            raise RuntimeError("AmbiguousIdentity in simulated APT changes")
        operations[key] = version
    if configured != changes:
        raise RuntimeError("Incomplete or additional APT configuration changes")
    return changes


def prepare(cache, packages, targets, hold):
    if not targets or cache.broken_count or cache.get_changes():
        raise RuntimeError("Empty selection or unresolved APT changes")
    roots, pins, proof, blocked = {}, [], [], []
    for expected in targets:
        key = expected["name"], expected["arch"]
        package = packages.get(key)
        if not package or key in roots or target(package) != expected:
            raise RuntimeError("APT candidate drift or ambiguous identity")
        candidate = package.candidate
        origins = sorted((o.origin, o.label, o.archive, o.site, o.component, o.trusted)
                         for o in candidate.origins)
        digest = candidate.record.get("SHA256")
        if not origins or not all(o[-1] for o in origins) or not digest:
            blocked.append(package.fullname + ": no trusted, hashed candidate")
        if package._pkg.selected_state == hold:
            blocked.append(package.fullname + ": held")
        proof.append(json.dumps([package.fullname, origins, digest], sort_keys=True))
        roots[key] = candidate.version
        pins.append(package.fullname + "=" + candidate.version)

    changes = simulate(pins)
    dependencies = []
    for (name, arch), version in sorted(changes.items()):
        if (name, arch) not in roots:
            dependencies.append(name + ":" + arch + "=" + version)
    if dependencies:
        blocked.append("Additional dependencies require explicit selection")
    for key, version in roots.items():
        if changes.get(key) != version:
            blocked.append(key[0] + ": simulated version mismatch")
    if not blocked:
        for key in roots:
            packages[key].mark_install(auto_fix=False, auto_inst=False, from_user=False)
        marked = cache.get_changes()
        if (cache.broken_count or len(marked) != len(roots) or
                any(p.marked_delete or not p.marked_upgrade or
                    roots.get(identity(p)) != p.candidate.version for p in marked)):
            blocked.append("Native APT plan differs from simulation")
    return dict(targets=targets, dependencies=dependencies, blocked=blocked, proof=proof,
                reboot_required=True if os.path.exists("/run/reboot-required") else None)


def execute(cache, packages, request, hold, reopen):
    expected = request.get("execute")
    targets = expected["targets"] if expected is not None else request["targets"]
    plan = prepare(cache, packages, targets, hold)
    if expected is None:
        return plan
    if plan != expected or plan["blocked"]:
        raise RuntimeError("APT proof drift or blocked transaction")
    names = [packages[t["name"], t["arch"]].fullname for t in targets]
    if not cache.commit(allow_unauthenticated=False):
        raise RuntimeError("APT commit failed")
    after = reopen()
    return dict(versions=[after[n].installed.version if n in after and after[n].installed
                          else None for n in names],
                reboot_required=True if os.path.exists("/run/reboot-required") else None)


def main(request):
    import apt
    import apt_pkg
    apt_pkg.init()
    with (apt_pkg.SystemLock() if "execute" in request else nullcontext()):
        cache = apt.Cache(memonly=True)
        if not any(f.archive and f.archive != "now" for f in cache._cache.file_list):
            raise RuntimeError("No repository indexes in the local APT cache")
        packages = {}
        for p in cache:
            if p.is_installed and p.is_upgradable:
                key = identity(p)
                if key in packages:
                    raise RuntimeError("AmbiguousIdentity in APT cache")
                packages[key] = p
        if request.get("inventory"):
            return list(inventory(packages.values()))
        return execute(cache, packages, request, apt_pkg.SELSTATE_HOLD,
                       lambda: apt.Cache(memonly=True))


if __name__ == "__main__":
    request = json.load(sys.stdin)
    with os.fdopen(os.dup(1), "w") as result:
        os.dup2(2, 1)  # Keep package-manager progress out of the JSON channel.
        json.dump(main(request), result)
