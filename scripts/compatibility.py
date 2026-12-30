"""Generate the public compatibility page and schema from reviewed observations."""

import argparse
import json
import re
from datetime import date
from pathlib import Path

DOCS = Path(__file__).resolve().parents[1] / "docs"
DATA = DOCS / "compatibility"
REPO = "https://github.com/sylin-org/s2"

# There are deliberately no arbitrary labels, notes, paths or external URLs.
ENV = {
    "id": r"E[0-9]{2,4}",
    "os": ["Alpine Linux", "Bluefin", "CachyOS", "Debian", "FreeBSD", "Guix System",
           "NixOS", "Omarchy", "Pop!_OS", "SteamOS", "Ubuntu", "Void Linux", "Windows 11 Pro"],
    "version": r"(?:rolling|[0-9]{2}H[12]|[0-9]{1,2}(?:\.[0-9]{1,8}){0,2}(?:-RELEASE| LTS)?)",
    "arch": ["x86_64", "i686"],
    "init": ["OpenRC", "systemd", "rc.d", "Shepherd", "runit", "SCM"],
    "desktop": ["KDE Plasma", "GDM greeter", "i3", "IceWM", "No GUI observed", "labwc",
                "LightDM greeter", "Sway", "COSMIC", "Gaming Mode", "Xfce", "Windows", "Hyprland",
                "Unrecorded"],
    "compositor": ["KWin", "Mutter", "Picom", "labwc", "Sway", "cosmic-comp",
                   "Gamescope", "Xfwm4", "DWM", "Hyprland", "Unknown", "N/A"],
    "session": ["Wayland", "X11", "Win32", "Unknown", "N/A"],
    "installation": ["APK", "rpm-ostree", "Native", "APT", "Declarative", "Native /opt",
                     "XBPS", "Elevated task", "Local DEB"],
}
STATUS = {"pass": "Pass", "partial": "Partial", "fail": "Fail", "untested": "—",
          "denied": "Denied", "unavailable": "Unavailable", "empty": "Empty", "na": "N/A"}
VERSION = r"[0-9]+\.[0-9]+\.[0-9]+"
COMMIT = r"[a-f0-9]{40}"
BASE = {
    "environment": ENV["id"], "systems": int, "date": r"[0-9]{4}-[0-9]{2}-[0-9]{2}",
    "release": VERSION, "context": ["peer", "local", "previous"],
}
LIFECYCLE = ["install", "settings", "reboot", "upgrade", "rename"]
CORE = ["card", "preview", "service", "package", "metric"]
MEDIA = ["localDisplay", "display", "playback", "recording", "capture"]
OBS = {**BASE, "candidate": COMMIT, **dict.fromkeys(LIFECYCLE + CORE + MEDIA, list(STATUS))}


def field(rule):
    if rule is int:
        return {"type": "integer", "minimum": 1}
    if isinstance(rule, list):
        return {"enum": rule}
    return {"type": "string", "pattern": f"^{rule}$"}


def record(properties, required=None):
    return {"type": "object", "additionalProperties": False,
            "properties": properties, "required": list(required or properties)}


def array(items):
    return {"type": "array", "minItems": 1, "items": items}


def schema():
    env = record({k: field(v) for k, v in ENV.items()})
    obs = record({k: field(v) for k, v in OBS.items()}, BASE)
    report = record({
        "releases": {"type": "object", "minProperties": 1, "propertyNames": field(VERSION),
                     "additionalProperties": field(COMMIT)},
        "client": field(VERSION), "observations": array(obs),
    })
    return {"$schema": "https://json-schema.org/draft/2020-12/schema",
            "oneOf": [array(env), report]}


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Repeated JSON key")
    return result


def read(name):
    return json.loads((DATA / name).read_text(encoding="utf-8"), object_pairs_hook=unique)


def valid(value, rule):
    if rule is int:
        return type(value) is int and value > 0
    return isinstance(value, str) and (
        value in rule if isinstance(rule, list) else re.fullmatch(rule, value) is not None
    )


def check_fields(row, rules, required):
    require(isinstance(row, dict) and set(required) <= row.keys() <= rules.keys(),
            "Unexpected or missing fields")
    for key, value in row.items():
        require(valid(value, rules[key]), f"Invalid value for {key}")


def validate(envs, data):
    require(isinstance(envs, list) and envs, "Missing environments")
    index = {}
    for env in envs:
        check_fields(env, ENV, ENV)
        require(env["id"] not in index, "Duplicate environment")
        index[env["id"]] = env
    require(isinstance(data, dict) and set(data) == {"releases", "client", "observations"},
            "Invalid report structure")
    pins = data["releases"]
    require(isinstance(pins, dict) and all(valid(k, VERSION) and valid(v, COMMIT)
            for k, v in pins.items()), "Invalid release pin")
    require(valid(data["client"], VERSION) and data["client"] in pins, "Unknown client")
    seen = set()
    require(isinstance(data["observations"], list), "Missing observations")
    for row in data["observations"]:
        check_fields(row, OBS, BASE)
        date.fromisoformat(row["date"])
        key = row["environment"]
        require(key in index and key not in seen, "Unknown or repeated observation")
        require(row["release"] in pins, "Missing release pin")
        if "candidate" in row:
            require(row["candidate"] not in pins.values(), "Candidate matches a published commit")
        seen.add(key)
    require(seen == set(index), "Missing observation")
    return index


def table(headers, rows):
    def line(cells):
        return "| " + " | ".join(map(str, cells)) + " |"
    return "\n".join([line(headers), line(["---"] * len(headers)), *map(line, rows)])


def render(envs, data):
    index = validate(envs, data)
    rows = data["observations"]
    current = [r for r in rows if r["context"] != "previous"]
    previous = [r for r in rows if r["context"] == "previous"]

    def total(items):
        return sum(r["systems"] for r in items)

    def passed(keys):
        return total(r for r in current if all(r.get(k) == "pass" for k in keys))

    def label(r):
        e = index[r["environment"]]
        return f'{e["os"]} {e["version"]}'

    def session(r):
        e = index[r["environment"]]
        parts = [e[k] for k in ("desktop", "compositor", "session") if e[k] != "N/A"]
        return " · ".join(dict.fromkeys(parts))

    def build(r):
        return "dev · `" + r["candidate"][:8] + "`" if "candidate" in r else r["release"]

    def results(items, heads, keys):
        return table(["Environment", *heads], (
            [r["environment"] + " · " + index[r["environment"]]["os"],
             *(STATUS[r.get(k, "untested")] for k in keys)] for r in items))

    def platforms(items):
        return table(["ID", "System", "CPU", "Manager", "Desktop / WM · compositor · session",
                      "S²", "Tested", "Count"], (
            [r["environment"], label(r), index[r["environment"]]["arch"],
             index[r["environment"]]["init"], session(r), build(r), r["date"], r["systems"]]
            for r in items))

    releases = []
    for version, commit in data["releases"].items():
        n = total(r for r in current if r["release"] == version and "candidate" not in r)
        earlier = total(r for r in previous if r["release"] == version and "candidate" not in r)
        if not (n or earlier):
            continue
        counts = [f"{n} in the live pass"] if n else []
        if earlier:
            counts.append(f"{earlier} in earlier evidence")
        releases.append(f"[{version}]({REPO}/releases/tag/v{version}) "
                        f"([`{commit[:8]}`]({REPO}/commit/{commit})) · {', '.join(counts)}")
    for revision in sorted({r["candidate"] for r in rows if "candidate" in r}):
        n = total(r for r in current if r.get("candidate") == revision)
        releases.append(f"Unpublished `{revision[:8]}` · {n} in the live pass")
    install = table(["Environment", "Method", "Install", "Settings", "Reboot", "OS upgrade", "Rename"], (
        [r["environment"] + " · " + index[r["environment"]]["os"],
         index[r["environment"]]["installation"],
         *(STATUS[r.get(k, "untested")] for k in LIFECYCLE)] for r in rows))
    return (DATA / "page.md.in").read_text(encoding="utf-8").format(
        live=total(current), prior=total(previous), client=data["client"],
        core_pass=passed(CORE), audio_pass=passed(["playback"]),
        display_pass=passed(["localDisplay"]), fleet_display_pass=passed(["display"]),
        platforms=platforms(current), history=platforms(previous) if previous else "None.",
        core=results(rows, ["Card", "Rename plan", "Services", "Packages", "Metrics"], CORE),
        media=results(current, ["Local display", "Fleet display", "Playback", "Recording", "Capture"], MEDIA),
        install=install, releases=" · ".join(releases),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail on invalid or stale documentation")
    args = parser.parse_args()
    page = render(read("environments.json"), read("validations.json"))
    outputs = {DOCS / "COMPATIBILITY.md": page,
               DATA / "schema.json": json.dumps(schema(), indent=2, ensure_ascii=False) + "\n"}
    for path, text in outputs.items():
        if args.check:
            require(path.exists() and path.read_text(encoding="utf-8") == text,
                    f"Regenerate {path.name} with python -B scripts/compatibility.py")
        else:
            path.write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
