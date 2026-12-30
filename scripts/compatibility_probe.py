"""Read the S² fleet envelope and emit only bounded, anonymous check outcomes."""

import argparse
import json
import subprocess
import sys
from collections import Counter

DOMAINS = {
    "service": "system.service.inventory",
    "package": "system.package.inventory",
    "metric": "system.metric.inventory",
    "display": "system.display.inventory",
    "playback": "system.audio.playback.inventory",
    "recording": "system.audio.recording.inventory",
}
COMMANDS = {
    "card": ["card"],
    "hostname": ["hostname"],
    "preview": ["plan", "set", "hostname", "s2-probe"],
    **{key: [domain, "take", "1"] for key, domain in DOMAINS.items()},
}


def classify(key, response):
    kind = response.get("kind")
    if key in DOMAINS:
        if kind != "query_result" or response.get("domain") != DOMAINS[key]:
            return "fail"
        rows = response.get("rows")
        if not isinstance(rows, list) or len(rows) > 1:
            return "fail"
        if not rows:
            return "empty"
        return "pass" if isinstance(rows[0], dict) and rows[0] else "fail"
    if key == "card":
        return "pass" if kind == "card" and response.get("arch") and response.get("init") else "fail"
    if response.get("namespace") != "system.host.name":
        return "fail"
    if key == "preview":
        return "pass" if kind == "namespace_receipt" and response.get("dry_run") is True else "fail"
    value = response.get("value", {}).get("value")
    return "pass" if kind == "namespace_read" and isinstance(value, str) and value else "fail"


def summarize(key, envelope):
    # A partially denied fleet query can exit nonzero with a valid per-member envelope.
    outcomes = Counter()
    seen = set()
    for section in ("results", "failures"):
        for entry in envelope[section]:
            host = entry["host"]
            if not host or host in seen:
                raise ValueError("Ambiguous response")
            seen.add(host)
            if section == "results":
                result = classify(key, entry["response"])
            else:
                result = {"policy_denied": "denied", "capability_unavailable": "unavailable"}.get(
                    entry["kind"], "fail")
            outcomes[result] += 1
    if envelope.get("skipped_hosts") or not seen:
        raise ValueError("Incomplete response")
    return seen, dict(outcomes)


def collect(cli, target, expected=None):
    roster = None
    counts = {}
    for key, args in COMMANDS.items():
        run = subprocess.run([cli, "fleet/" + target, *args, "--json"],
                             capture_output=True, timeout=120, check=False)
        envelope = json.loads(run.stdout)
        seen, counts[key] = summarize(key, envelope)
        if expected is not None and len(seen) != expected:
            raise ValueError("Unexpected number of responses")
        if (roster is not None and seen != roster) or (run.returncode and not envelope["failures"]):
            raise ValueError("Inconsistent response")
        roster = seen
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="s2")
    parser.add_argument("--target", default="all", help="Fleet selector. Default checks all visible members.")
    parser.add_argument("--expected", type=int, help="Require this many distinct responses on every check.")
    options = parser.parse_args()
    try:
        summary = collect(options.cli, options.target, options.expected)
    except (OSError, ValueError, TypeError, AttributeError, KeyError, subprocess.SubprocessError):
        sys.exit("Probe incomplete. Inspect the failing query privately before recording any result.")
    print(json.dumps(summary, indent=2))
    return int(any("fail" in counts for counts in summary.values()))


if __name__ == "__main__":
    sys.exit(main())
