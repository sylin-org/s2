"""Ephemeral load client. Send as stdin on the viewer. No payloads leave this process."""

import base64
import http.client
import json
import socket
import ssl
import sys
import threading
import time
from urllib.parse import quote

with open("clients.json", encoding="utf8") as settings:
    config = json.load(settings)
context = ssl.create_default_context(cadata=config["ca"])
port = config["port"]
results = {}
started = time.monotonic()
duration = int(sys.argv[1])
native = len(sys.argv) >= 3 and sys.argv[2] == "1"
cycles = int(sys.argv[3]) if len(sys.argv) >= 4 else 0


def stream(kind, delay, length, cycle=0):
    time.sleep(max(0, started + delay - time.monotonic()))
    frames = kind != "metrics"
    name = "frames" if frames else "metrics"
    row = next(x for x in config["clients"] if x["name"] == name)
    host = row["host"]
    auth = base64.b64encode(("koi:" + row["token"]).encode()).decode()
    cmd = (
        "watch display.capture width=640 every "
        + ("30hz" if native else "100ms")
        + " as mjpeg"
        if frames
        else "watch metrics every 500ms"
    )
    request = (
        f"GET /api/v1/s2?c={quote(cmd)} HTTP/1.1\r\nHost: {host}:{port}\r\n"
        f"Authorization: Basic {auth}\r\nConnection: close\r\n\r\n"
    )
    stats = results[f"{kind}-{cycle}" if cycle else kind] = {
        "count": 0,
        "bytes": 0,
        "gap": 0,
        "skips": 0,
        "windows": {},
    }
    try:
        with (
            socket.create_connection(("127.0.0.1", port), timeout=10) as raw,
            context.wrap_socket(raw, server_hostname=host) as tls,
        ):
            tls.sendall(request.encode())
            response = http.client.HTTPResponse(tls)
            response.begin()
            stats["status"] = response.status
            assert response.status == 200
            assert (
                "multipart/" if frames else "text/event-stream"
            ) in response.getheader("Content-Type")
            last = None
            end = started + delay + length
            while time.monotonic() < end:
                line = response.readline(262144)
                if not line:
                    raise EOFError
                if frames:
                    if not line.strip():
                        continue
                    assert line.strip() == b"--s2-frame"
                    headers = http.client.parse_headers(response)
                    size = int(headers["Content-Length"])
                    assert 0 < size < 8_000_000
                    data = response.read(size)
                    assert len(data) == size and data.startswith(
                        (b"\x89PNG", b"\xff\xd8")
                    )
                    assert int(headers["X-S2-Width"]) == 640
                    stats["format"] = headers["Content-Type"]
                    stats["height"] = int(headers["X-S2-Height"])
                    if native:
                        stats["encoder"] = headers["X-S2-Encoder"]
                        stats["native"] = [
                            int(headers["X-S2-Native-Width"]),
                            int(headers["X-S2-Native-Height"]),
                        ]
                        stats["changed"] = stats.get("changed", 0) + (
                            float(headers["X-S2-Motion"]) > 0
                        )
                    assert int(headers["X-S2-Seq"]) == stats["count"] + 1
                else:
                    if not line.startswith(b"data:"):
                        continue
                    data = line[5:].strip()
                    event = json.loads(data)
                    if not isinstance(event, dict) or b"cpu.total" not in data:
                        stats["skips"] += 1
                        continue
                now = time.monotonic()
                if last is None:
                    stats["first"] = round(now - started - delay, 3)
                else:
                    stats["gap"] = max(stats["gap"], round(now - last, 3))
                last = now
                stats["bytes"] += len(data)
                del data
                stats["count"] += 1
                window = int((now - started) // 10)
                stats["windows"][window] = stats["windows"].get(window, 0) + 1
                if kind == "slow":
                    time.sleep(0.5)
            response.close()
            assert stats["count"] > 0
    except (
        AssertionError,
        OSError,
        EOFError,
        ValueError,
        TypeError,
        http.client.HTTPException,
    ) as err:
        stats["error"] = type(err).__name__
    stats["elapsed"] = round(time.monotonic() - started - delay, 3)


work = [("metrics", 0, duration), ("video", 0, duration)]
if duration >= 120 and not native:
    work += [
        ("slow", duration // 3, duration // 6),
        ("rejoin", 2 * duration // 3, duration // 6),
    ]
threads = [threading.Thread(target=stream, args=args) for args in work]
for thread in threads:
    thread.start()
while any(t.is_alive() for t in threads):
    time.sleep(2)
    print(
        json.dumps(
            {
                k: {x: v for x, v in s.items() if x != "windows"}
                for k, s in list(results.items())
            }
        ),
        flush=True,
    )
    if any("error" in s for s in results.values()):
        break
for i in range(1, cycles + 1):
    if any("error" in s or "elapsed" not in s for s in results.values()):
        break
    offset = duration + (i - 1) * 12 + 6
    pair = [
        threading.Thread(target=stream, args=(kind, offset, 6, i))
        for kind in ("metrics", "video")
    ]
    for thread in pair:
        thread.start()
    for thread in pair:
        thread.join()
    print(
        json.dumps(
            {
                "cycle": i,
                "video": results[f"video-{i}"],
                "metrics": results[f"metrics-{i}"],
            }
        ),
        flush=True,
    )
print(json.dumps({"results": results}), flush=True)
if len(results) != len(work) + cycles * 2 or any(
    "error" in s or "elapsed" not in s for s in results.values()
):
    import os

    os._exit(1)
