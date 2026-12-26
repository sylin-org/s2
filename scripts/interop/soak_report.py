"""Reduce a completed soak_lab.py log to a Markdown report without host identifiers."""

import json
import sys
from pathlib import Path
from statistics import median

LABELS = {
    ("desk", "koi"): "Koi viewer",
    ("frames", "koi"): "Koi frame target",
    ("frames", "app"): "S² frame producer",
    ("metrics", "koi"): "Koi metrics target",
    ("metrics", "app"): "S² native metrics",
}


def load(path):
    log = [json.loads(line) for line in path.read_text(encoding="utf8").splitlines()]
    assert log[-1].get("clean"), "missing cleanup confirmation"
    length = log[0]["seconds"]
    assert length >= 120 or log[0].get("cycles"), "use a sustained run"
    start = next(row["begin"] for row in log if "begin" in row)
    end = next(row["end"] for row in log if "end" in row)
    streams = next(
        row["client"]["results"] for row in log if "results" in row.get("client", {})
    )
    samples = {label: [] for label in LABELS.values()}
    for row in log:
        for proc, values in row.get("samples", {}).items():
            samples[LABELS[row["role"], proc]].append(
                (row["at"] - start, row["mono"], *values)
            )
    return length, end - start, streams, samples


def interval(series, start, end):
    region = [v for v in series if start <= v[0] <= end]
    if len(region) < 2 or region[-1][0] - region[0][0] < (end - start) - 6:
        raise ValueError(f"missing samples between {start} and {end}")
    return region


def cpu(rows):
    return 100 * (rows[-1][2] - rows[0][2]) / (rows[-1][1] - rows[0][1])


def render(path):
    n, end, streams, samples = load(path)
    if "video-1" in streams:
        return reconnect(n, end, streams, samples)
    print(f"## Streams over {n} seconds\n")
    print(
        "| Reader | Validated items | Items/s | Data (MiB) | First item (ms) | Longest gap (ms) |"
    )
    print("| --- | ---: | ---: | ---: | ---: | ---: |")
    for key, name in [
        ("video", "Primary video"),
        ("metrics", "CPU updates"),
        ("slow", "Slow reader"),
        ("rejoin", "Fresh reader"),
    ]:
        s = streams[key]
        assert s["status"] == 200 and "error" not in s and s["count"] > 0
        assert s["elapsed"] >= (n if key in ("video", "metrics") else n // 6)
        print(
            f"| {name} | {s['count']:,} | {s['count'] / s['elapsed']:.2f} | {s['bytes'] / 1048576:.2f} | {s['first'] * 1000:.0f} | {s['gap'] * 1000:.0f} |"
        )
    print(
        "\nOnly validated payload bytes count. CPU totals exclude other SSE records. The slow reader sleeps 500 ms after each read. It can leave unread bytes in transport buffers.\n"
    )
    print("## CPU usage as a percentage of one logical core\n")
    ranges = [
        (-18, -2),
        (4, n - 4),
        (5, n // 3 - 5),
        (n // 3 + 5, n // 3 + n // 6 - 5),
        (2 * n // 3 + 5, 2 * n // 3 + n // 6 - 5),
        (end + 5, end + 29),
    ]
    print(
        "| Process | Before | Overall | Primary only | With slow reader | With fresh reader | After |"
    )
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for name, series in samples.items():
        print(
            "| "
            + name
            + " | "
            + " | ".join(f"{cpu(interval(series, *r)):.2f}%" for r in ranges)
            + " |"
        )
    print(
        "\nEach measure uses the change in process and waited-child CPU time divided by host monotonic time. Overall excludes four seconds at each boundary. Reader phases omit five seconds at each boundary. Primary only uses the initial pair of streams. The after window starts five seconds after the client exits.\n"
    )
    print("## Memory and connection cleanup\n")
    print(
        "Each group shows the idle median, highest observed value during streaming, and median after disconnect. RSS includes retained memory. A two-second sample interval can miss short peaks.\n"
    )
    print(
        "| Process | RSS (MiB) | File descriptors | Threads | Established IPv4 TCP sockets |"
    )
    print("| --- | --- | --- | --- | --- |")
    for name, series in samples.items():
        before, active, after = [
            interval(series, *r) for r in (ranges[0], (0, n), ranges[-1])
        ]
        groups = []
        for col in range(3, 7):
            values = [
                func(row[col] for row in region)
                for func, region in [(median, before), (max, active), (median, after)]
            ]
            groups.append(
                " / ".join(f"{x / 1024:.2f}" if col == 3 else f"{x:g}" for x in values)
            )
        print("| " + name + " | " + " | ".join(groups) + " |")


def reconnect(n, end, streams, samples):
    cycles = (len(streams) - 2) // 2
    assert cycles and end >= n + 12 * cycles
    print(f"## Native desktop at a requested 30 Hz and {cycles} paired reconnects\n")
    print(
        "| Phase | Items | Items/s | MiB | Median first (ms) | Worst first (ms) | Longest gap (ms) |"
    )
    print("| --- | ---: | ---: | ---: | ---: | ---: | ---: |")
    for kind in ("video", "metrics"):
        repeat = [streams[f"{kind}-{i}"] for i in range(1, cycles + 1)]
        for label, rows in [
            (f"Initial {kind}", [streams[kind]]),
            (f"Repeated {kind}", repeat),
        ]:
            assert all(
                s["status"] == 200 and "error" not in s and s["count"] > 0 for s in rows
            )
            first = [s["first"] * 1000 for s in rows]
            count = sum(s["count"] for s in rows)
            elapsed = sum(s["elapsed"] for s in rows)
            size = sum(s["bytes"] for s in rows) / 1048576
            gap = max(s["gap"] for s in rows) * 1000
            print(
                f"| {label} | {count:,} | {count / elapsed:.2f} | {size:.2f} | {median(first):.0f} | {max(first):.0f} | {gap:.0f} |"
            )
    print(
        "\nCPU as a percentage of one logical core. Repeated cycles include the six-second rests.\n"
    )
    print(
        "| Process | Initial CPU | Cycles CPU | After CPU | RSS MiB before / peak / after | FDs before / peak / after | Idle TCP recoveries |"
    )
    print("| --- | ---: | ---: | ---: | --- | --- | ---: |")
    for name, series in samples.items():
        before = interval(series, -17, -2)
        after = interval(series, end + 6, end + 29)
        live = interval(series, 0, end)
        baseline = median(r[6] for r in before)
        # Check the last three seconds of every six-second idle period.
        idle = 0
        for i in range(cycles):
            t = n + 12 * i
            idle += any(t + 3 <= r[0] < t + 6 and r[6] == baseline for r in series)
        groups = []
        for col, scale in ((3, 1024), (4, 1)):
            values = [
                fn(r[col] for r in region) / scale
                for fn, region in [(median, before), (max, live), (median, after)]
            ]
            groups.append(
                " / ".join(f"{x:.2f}" if col == 3 else f"{x:g}" for x in values)
            )
        print(
            f"| {name} | {cpu(interval(series, 4, n - 4)):.2f}% | {cpu(interval(series, n, end)):.2f}% | {cpu(after):.2f}% | {groups[0]} | {groups[1]} | {idle}/{cycles} |"
        )


if __name__ == "__main__":
    render(Path(sys.argv[1]))
